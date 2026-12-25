// Real Chromium owns the layout: jsdom cannot see a shrunk flex item paint its
// unclipped text over the next one, which made two status texts read as one
// overlaid line (#326).
import assert from 'node:assert/strict';
import test from 'node:test';
import { spawn } from 'node:child_process';
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { build } from './test-support/cached-build.mjs';

const require = createRequire(import.meta.url);
const rendererDir = fileURLToPath(new URL('.', import.meta.url));

// Electron needs a display server; the Linux CI lanes have none, so the probe runs where a desktop exists.
const headlessLinux = process.platform === 'linux' && !process.env.DISPLAY && !process.env.WAYLAND_DISPLAY;

// The report's geometry: a ~391px transcript column at UI scale 1.15, Korean,
// a turn quiet for two minutes with its clock and token count running.
const PROBE = `
import { createRoot } from 'react-dom/client';
import { flushSync } from 'react-dom';
import i18n from './i18n';
import ko from './locales/ko.json';
import { LiveActivity } from './transcript-status';

// 'quiet': the report's quiet turn in Korean; 'long': an English runtime
// status far wider than a phone's column, with its clock and token count.
(window as any).runLiveActivityProbe = async (widths: number[], kind = 'quiet') => {
  i18n.addResourceBundle('ko', 'translation', ko);
  await i18n.changeLanguage(kind === 'quiet' ? 'ko' : 'en');
  document.documentElement.style.setProperty('--mx-ui-scale', '1.15');
  const now = Date.now();
  const spinner = kind === 'quiet'
    ? { mode: 'requesting', quiet: { since: now - 150_000, wait: 'model', warnMs: 0 } }
    : { mode: 'reconnecting', verb: 'Sign-in expired — switching to the next account' };
  const snapshot = {
    busy: true,
    spinner: { active: true, startedAt: now - 275_000, outputTokens: 12_400, ...spinner },
  };
  const results = [];
  for (const width of widths) {
    const host = document.createElement('div');
    host.style.width = width + 'px';
    document.body.append(host);
    const root = createRoot(host);
    flushSync(() => root.render(<LiveActivity snapshot={snapshot as any} />));
    await document.fonts.ready;
    await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const row = host.querySelector('.live-activity-status')!;
    const items = [...row.children]
      .filter((element) => element.textContent!.trim())
      .map((element) => {
        const box = element.getBoundingClientRect();
        const range = document.createRange();
        range.selectNodeContents(element);
        const ink = range.getBoundingClientRect();
        // Text an ellipsis cuts paints only up to its clipping box.
        const clips = [element, ...element.querySelectorAll('*')]
          .filter((node) => getComputedStyle(node).overflowX === 'hidden')
          .map((node) => node.getBoundingClientRect().right);
        return {
          name: element.className || element.tagName,
          text: element.textContent,
          left: box.left,
          top: box.top,
          inkRight: Math.min(ink.right, ...clips),
          cut: ink.right > Math.min(...clips, Infinity) + 0.5,
        };
      });
    results.push({ width, columnRight: host.getBoundingClientRect().right, items });
    root.unmount();
    host.remove();
  }
  return results;
};
`;

test('the live status line stays one row and never paints one item over the next while the quiet cue shows', {
  timeout: 45_000,
  skip: headlessLinux && 'no display server for Electron',
}, async (t) => {
  const scratch = await mkdtemp(join(tmpdir(), 'mixdog-live-activity-layout-'));
  try {
    const bundle = await build({
      stdin: { contents: PROBE, loader: 'tsx', resolveDir: rendererDir, sourcefile: 'live-activity-probe.tsx' },
      outfile: 'entry.js',
      bundle: true,
      write: false,
      format: 'iife',
      platform: 'browser',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"' },
    });
    await writeFile(join(scratch, 'entry.js'), bundle.outputFiles.find(({ path }) => path.endsWith('entry.js')).text);
    const links = [
      require.resolve('pretendard/dist/web/variable/pretendardvariable-dynamic-subset.css'),
      ...['font-faces.css', 'styles.css', 'desktop.css'].map((name) => join(rendererDir, name)),
    ]
      .map((path) => `<link rel="stylesheet" href="${pathToFileURL(path).href}">`)
      .join('\n');
    await writeFile(
      join(scratch, 'index.html'),
      `<!doctype html><html lang="ko"><head><meta charset="utf-8">${links}</head><body><script src="./entry.js"></script></body></html>`
    );
    await writeFile(
      join(scratch, 'main.cjs'),
      `
      const { app, BrowserWindow } = require("electron");
      const { writeFileSync } = require("node:fs");
      const { join } = require("node:path");
      app.setPath("userData", join(__dirname, "profile"));
      app.disableHardwareAcceleration();
      app.whenReady().then(async () => {
        const win = new BrowserWindow({
          show: false, width: 1000, height: 600,
          webPreferences: { offscreen: true, backgroundThrottling: false, nodeIntegration: false },
        });
        await win.loadFile(join(__dirname, "index.html"));
        const results = {
          quiet: await win.webContents.executeJavaScript("window.runLiveActivityProbe([391, 300], 'quiet')"),
          long: await win.webContents.executeJavaScript("window.runLiveActivityProbe([360, 300], 'long')"),
        };
        writeFileSync(join(__dirname, "result.json"), JSON.stringify(results));
        win.destroy();
        app.quit();
      }).catch((error) => { console.error(error); app.exit(1); });
    `
    );
    const env = { ...process.env };
    delete env.ELECTRON_RUN_AS_NODE;
    const child = spawn(require('electron'), [join(scratch, 'main.cjs')], {
      env,
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
      signal: t.signal,
    });
    let output = '';
    for (const stream of [child.stdout, child.stderr]) {
      stream.on('data', (chunk) => {
        output = (output + chunk).slice(-8_000);
      });
    }
    const code = await new Promise((resolve, reject) => {
      child.once('error', reject);
      child.once('close', resolve);
    });
    assert.equal(code, 0, output);
    const { quiet, long } = JSON.parse(await readFile(join(scratch, 'result.json'), 'utf8'));
    assert.equal(quiet.length, 2);
    assert.equal(long.length, 2);
    // A status too long for the row ellipsizes; the clock after it is drawn whole.
    for (const { width, items } of long) {
      const layout = JSON.stringify(items);
      const meta = items.find((item) => item.name === 'live-activity-meta');
      assert.ok(meta && !meta.cut && /\d/.test(meta.text), `${width}px: the clock was pushed out: ${layout}`);
      assert.ok(
        items.find((item) => item.name !== 'live-activity-meta')?.cut,
        `${width}px: the status did not give way: ${layout}`
      );
    }
    for (const { width, items } of quiet) {
      assert.ok(
        items.some((item) => /live-activity-quiet/.test(item.name)),
        `${width}px: no quiet cue: ${JSON.stringify(items)}`
      );
    }
    for (const { width, columnRight, items } of [...quiet, ...long]) {
      const layout = JSON.stringify(items);
      assert.ok(
        items.every((item) => Math.abs(item.top - items[0].top) <= 2),
        `${width}px: the line wrapped: ${layout}`
      );
      for (const [index, item] of items.entries()) {
        assert.ok(item.inkRight <= columnRight + 0.5, `${width}px: ${item.name} runs past the column: ${layout}`);
        const next = items[index + 1];
        if (!next || Math.abs(next.top - item.top) > 2) continue;
        assert.ok(item.inkRight <= next.left + 0.5, `${width}px: ${item.name} paints over ${next.name}: ${layout}`);
      }
    }
  } finally {
    await rm(scratch, { recursive: true, force: true });
  }
});
