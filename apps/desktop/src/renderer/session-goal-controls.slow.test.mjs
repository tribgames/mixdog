import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from 'esbuild';
import puppeteer from 'puppeteer-core';
// One Chrome for the file's browser checks (each check has a page of its own): starting a browser per check was a second of each.
let browserLaunch;
const sharedBrowser = () =>
  (browserLaunch ??= puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  }));
test.after(async () => {
  if (browserLaunch) await (await browserLaunch).close();
});

async function isolatedPage(t) {
  const browser = await sharedBrowser();
  const context = await browser.createBrowserContext();
  t.after(() => context.close());
  return context.newPage();
}

const STOP_CONFIRM = '.session-goal-confirm .session-goal-actions button:last-child';

let stopConfirmationBundle;
async function openStopConfirmation(t) {
  stopConfirmationBundle ??= build({
    // Vite-only `?worker` imports carry no esbuild meaning, and the capsule
    // never reaches a Monaco worker at runtime.
    plugins: [
      {
        name: 'worker-stub',
        setup(builder) {
          builder.onResolve({ filter: /\?worker$/ }, (args) => ({ path: args.path, namespace: 'worker-stub' }));
          builder.onLoad({ filter: /.*/, namespace: 'worker-stub' }, () => ({
            contents: 'export default class {};',
            loader: 'js',
          }));
        },
      },
    ],
    stdin: {
      contents: `
        import React from 'react';
        import { createRoot } from 'react-dom/client';
        import { SessionGoalIsland } from './SessionGoalIsland.tsx';
        window.__calls = [];
        window.mixdogDesktop = {
          invokeCapability: async (request) => {
            window.__calls.push(request);
            return { value: { ok: true } };
          },
        };
        createRoot(document.querySelector('.composer-island-pill')).render(React.createElement(SessionGoalIsland, {
          snapshot: {
            sessionId: 'stop-confirm',
            goal: {
              id: 'long-goal', status: 'active', objective: 'Finish the approved verification work',
              timeLimitMs: 3600000, timeUsedMs: 120000, remainingMs: 3480000,
            },
            todo: {
              phases: [{ name: 'Plan', tasks: Array.from({ length: 24 }, (_, index) => ({
                status: index === 0 ? 'in_progress' : 'pending',
                content: 'Task ' + (index + 1) + ': retain the original evidence and verify every result before reporting completion.',
              })) }],
              completed: 0, abandoned: 0, total: 24,
            },
          },
        }));
      `,
      resolveDir: fileURLToPath(new URL('.', import.meta.url)),
      loader: 'tsx',
    },
    outfile: 'goal-stop-confirmation.js',
    bundle: true,
    write: false,
    format: 'iife',
    jsx: 'automatic',
    loader: {
      '.woff': 'dataurl',
      '.woff2': 'dataurl',
      '.ttf': 'dataurl',
      '.svg': 'dataurl',
      '.jpg': 'dataurl',
      '.webm': 'empty',
    },
  });
  const bundle = await stopConfirmationBundle;
  const script = bundle.outputFiles.find((file) => file.path.endsWith('.js')).text;
  const css = (
    await Promise.all(
      ['./desktop/15-composer.css', './desktop/22-markdown.css'].map((path) =>
        readFile(new URL(path, import.meta.url), 'utf8')
      )
    )
  ).join('\n');
  const page = await isolatedPage(t);
  await page.setViewport({ width: 900, height: 800 });
  await page.setContent(`<!doctype html><html><head><style>
    :root {
      --mx-icon-md: 16px;
      --mx-font-category: 15px; --mx-font-minor: 14px; --mx-font-meta: 13px;
      --mx-line-emphasis: 22px; --mx-line-ui: 20px; --mx-line-minor: 18px;
      --mx-text: #ddd; --mx-text-muted: #aaa; --mx-border: #444;
      --mx-bg-base: #181818; --mx-workspace-sheet: #222; --mx-radius-pill: 999px;
    }
    body { margin: 0; font-family: sans-serif; }
    ${css}
    /* The composer stack the island sits on: whatever leaves the panel's
       clip lands on this surface instead of the button the user aimed at. */
    .composer-region { position: fixed; right: 0; bottom: 0; left: 0; padding: 0 12px 16px; }
    .composer-input { height: 96px; }
  </style></head><body>
    <div class="composer-region">
      <div class="composer-island-slot"><div class="composer-island-stage">
        <div class="composer-island" data-expanded="goal"><div class="composer-island-pill"></div></div>
      </div></div>
      <div class="composer-input"></div>
    </div>
  </body></html>`);
  await page.addScriptTag({ content: script });
  await page.waitForSelector('.session-goal-trigger');
  await page.click('.session-goal-trigger');
  await page.waitForSelector('.session-goal-controls .session-goal-control:first-child', { visible: true });
  await page.click('.session-goal-controls .session-goal-control:first-child');
  await page.waitForSelector('.session-goal-confirm');
  return page;
}

test('stopping a Goal with a long checklist keeps its confirmation pressable and right-aligned, and confirming sends the stop action', async (t) => {
  const page = await openStopConfirmation(t);
  const reachable = await page.$eval(STOP_CONFIRM, (button) => {
    const { x, y, width, height } = button.getBoundingClientRect();
    const hit = document.elementFromPoint(x + width / 2, y + height / 2);
    return {
      covering: hit === button || button.contains(hit) ? '' : hit?.className || hit?.tagName || 'nothing',
      inside:
        button.getBoundingClientRect().bottom <=
        document.querySelector('.session-goal-panel').getBoundingClientRect().bottom + 1,
    };
  });
  assert.equal(reachable.covering, '', 'the stop confirmation must receive the press itself');
  assert.equal(reachable.inside, true, 'the stop confirmation must stay inside the drawer it opened in');
  const trailingGap = await page.$eval(STOP_CONFIRM, (button) => {
    const row = button.closest('.session-goal-actions').getBoundingClientRect();
    return row.right - button.getBoundingClientRect().right;
  });
  assert.ok(Math.abs(trailingGap) < 0.5, `the stop confirmation buttons are right-aligned (gap ${trailingGap})`);
  await page.click(STOP_CONFIRM);
  const calls = await page.evaluate(() => window.__calls);
  assert.deepEqual(
    calls.at(-1),
    {
      sessionId: 'stop-confirm',
      capability: 'goalControl',
      args: [{ action: 'stop', expectedGoalId: 'long-goal' }],
    },
    'confirming stop sends the stop action for this session'
  );
});
