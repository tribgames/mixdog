// Usage (from apps/desktop):
//   node scripts/probes/part-shot.mjs <part.tsx> --out=<dir> [--before=<git ref>] [--eval=<file.js> ...]
//     [--only=desktop|phone] [--window=<width>x<height>] [--scale=1.25] [--theme=dark|white] [--lang=en|ko|...]
// Draws one part of the renderer in headless Chrome at the desktop's and the phone's size, over the app's own styles and
// fonts, with no app, core or sign-in. `part.tsx` may stand anywhere: it default-exports a component that fills the page,
// and imports renderer modules as `@renderer/<path>`. What the part asks of the host it answers itself, on
// `window.mixdogDesktop`. A conversation is `@renderer/test-support/conversation`.
// Writes <out>/<size>.png, then for each --eval file (an async function body; its `return` value is printed under
// "results") <out>/<size>-<file name>.png. "layout" names what is cut or overlaps in each picture.
// --before draws the same part over the renderer of that commit first, under the same names with `before-` in front.
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdir, mkdtemp, rm, symlink, writeFile } from 'node:fs/promises';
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
import { layoutFaults } from './page-layout.mjs';
import { PHONE_USER_AGENT, pageSettled, readStep } from './page-settled.mjs';

const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: {
    out: { type: 'string' },
    before: { type: 'string' },
    eval: { type: 'string', multiple: true, default: [] },
    only: { type: 'string' },
    window: { type: 'string', default: '1100x900' },
    scale: { type: 'string', default: '1' },
    theme: { type: 'string', default: 'dark' },
    lang: { type: 'string', default: 'en' },
  },
});
const [width, height] = values.window.split('x').map(Number);
const deviceScaleFactor = Number(values.scale);
const SIZES = {
  desktop: {
    userAgent:
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140 Electron/38',
    viewport: { width, height, deviceScaleFactor },
  },
  phone: {
    userAgent: PHONE_USER_AGENT,
    viewport: { width: 412, height: 915, deviceScaleFactor, isMobile: true, hasTouch: true },
  },
};
if (
  positionals.length !== 1 ||
  !values.out ||
  (values.only && !SIZES[values.only]) ||
  !(width > 0 && height > 0 && deviceScaleFactor > 0)
)
  throw new Error(
    'usage: part-shot.mjs <part.tsx> --out=<dir> [--before=<git ref>] [--eval=<file.js> ...] [--only=desktop|phone] ' +
      '[--window=<width>x<height>] [--scale=<n>] [--theme=dark|white] [--lang=<code>]'
  );
const app = fileURLToPath(new URL('../..', import.meta.url));
const repo = join(app, '../..');
const part = resolve(positionals[0]);
const out = resolve(values.out);
const steps = await Promise.all(values.eval.map(readStep));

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

/** The sources a part is built from, as they stood at `ref`, in `dir`. */
async function checkOut(ref, dir) {
  await mkdir(dir);
  const archive = spawn(
    'git',
    ['archive', '--format=tar', ref, 'apps/desktop/src', 'apps/relay/lib', 'packages', 'src'],
    { cwd: repo, stdio: ['ignore', 'pipe', 'inherit'], windowsHide: true }
  );
  const unpack = spawn('tar', ['-x', '-C', dir], { stdio: ['pipe', 'inherit', 'inherit'], windowsHide: true });
  archive.stdout.pipe(unpack.stdin);
  const ends = await Promise.all([archive, unpack].map((child) => once(child, 'close')));
  if (ends.some(([code]) => code !== 0)) throw new Error(`could not take the sources of ${ref}`);
  for (const owner of ['.', 'apps/desktop', 'packages/protocol-client'])
    await symlink(join(repo, owner, 'node_modules'), join(dir, owner, 'node_modules'), 'junction');
}

/** The page of the part over the renderer of `tree`, written in `site`. */
async function writePage(tree, site) {
  const renderer = join(tree, 'apps/desktop/src/renderer');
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
    nodePaths: [join(app, 'node_modules'), join(repo, 'node_modules')],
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
  return pathToFileURL(index).href;
}

const work = await mkdtemp(join(tmpdir(), 'mixdog-part-'));
let browser;
try {
  const pages = [];
  if (values.before) {
    await checkOut(values.before, join(work, 'tree'));
    pages.push(['before-', await writePage(join(work, 'tree'), join(work, 'before'))]);
  }
  pages.push(['', await writePage(repo, join(work, 'now'))]);
  await mkdir(out, { recursive: true });

  browser = await puppeteer.launch({
    ...resolveBrowserLaunchOptions(),
    headless: true,
    args: buildPuppeteerLaunchArgs(['--allow-file-access-from-files']),
  });
  const files = [];
  const results = {};
  const layout = {};
  const problems = [];
  for (const [prefix, url] of pages)
    for (const size of values.only ? [values.only] : Object.keys(SIZES)) {
      const page = await (await browser.createBrowserContext()).newPage();
      page.on('pageerror', (error) => problems.push(`${prefix}${size}: ${error.stack ?? error}`));
      page.on(
        'console',
        (message) => message.type() === 'error' && problems.push(`${prefix}${size}: ${message.text()}`)
      );
      await page.emulate(SIZES[size]);
      await page.goto(url);
      await page.evaluate(() => window.drawn);
      const shoot = async (name) => {
        if (!(await page.evaluate(pageSettled))) problems.push(`${name}: the page was still changing after 3 s`);
        const file = join(out, `${name}.png`);
        await page.screenshot({ path: file });
        files.push(file);
        const faults = await page.evaluate(layoutFaults);
        if (faults.length) layout[name] = faults;
      };
      await shoot(`${prefix}${size}`);
      for (const { name, body } of steps) {
        const step = `${prefix}${size}-${name}`;
        results[step] = await page.evaluate(body);
        await shoot(step);
      }
    }
  console.log(JSON.stringify({ files, results, layout, problems }));
} finally {
  await browser?.close();
  await rm(work, { recursive: true, force: true });
}
