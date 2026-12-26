import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';

const lazyChunkBoundary = {
  name: 'lazy-chunk-boundary',
  setup(pluginBuild) {
    pluginBuild.onResolve({ filter: /.*/ }, (args) =>
      args.kind === 'dynamic-import' ? { path: args.path, external: true } : null
    );
  },
};

// Settings › Agents › edit with a three-model chain and a deletable agent: the
// screen whose footer and chain controls are measured below.
const PAGE = `
  import "./process-shim";
  import React from "react";
  import { createRoot } from "react-dom/client";
  import { AgentEditorDialog } from "./workflow-dialogs";

  const high = [{ value: "high", label: "High" }, { value: "xhigh", label: "XHigh" }];
  const option = (provider, model, display) => ({ provider, model, display, effortOptions: high, fastCapable: false, fastPreferred: false });
  const models = [
    option("openai-oauth", "gpt-6.3-astra", "GPT-6.3-Astra"),
    option("anthropic-oauth", "claude-opus-5.5", "Claude Opus 5.5"),
    option("antigravity", "gemini-4-neon", "Gemini 4 Neon"),
    option("openai", "gpt-6-mini", "GPT-6 Mini"),
  ];
  const route = {
    provider: "openai-oauth", model: "gpt-6.3-astra", effort: "high",
    fallbacks: [
      { provider: "anthropic-oauth", model: "claude-opus-5.5", effort: "high" },
      { provider: "antigravity", model: "gemini-4-neon", effort: "xhigh" },
    ],
  };
  const agent = { id: "reviewer", name: "Reviewer", description: "Reviews pull requests before they merge", body: "Review changes.", route };
  createRoot(document.getElementById("root")).render(
    <AgentEditorDialog agent={agent} deletable models={models} busy={false} onCancel={() => {}} onSave={() => {}} onDelete={() => {}} />
  );
`;

const ANDROID_UA =
  'Mozilla/5.0 (Linux; Android 14; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Mobile Safari/537.36';

const measure = () => {
  const rect = (element) => element.getBoundingClientRect();
  const box = (element) => {
    const r = rect(element);
    const style = getComputedStyle(element);
    return {
      label: element.textContent.trim(),
      left: r.left,
      right: r.right,
      top: r.top,
      bottom: r.bottom,
      width: r.width,
      height: r.height,
      cy: r.top + r.height / 2,
      background: style.backgroundColor,
    };
  };
  // A finger landing `reach` off the centre in any direction still lands on the control.
  const touch = (element, reach) => {
    const r = rect(element);
    const x = r.left + r.width / 2;
    const y = r.top + r.height / 2;
    return [
      [x - reach, y],
      [x + reach, y],
      [x, y - reach],
      [x, y + reach],
    ].every(([px, py]) => element.contains(document.elementFromPoint(px, py)));
  };
  const dialog = document.querySelector('.mx-dialog-card');
  const footer = dialog.querySelector('.mx-dialog-foot');
  const rows = [...dialog.querySelectorAll('.route-chain-row')];
  const add = [...dialog.querySelectorAll('button')].find(
    (button) => button.textContent.trim() === 'Add fallback model'
  );
  return {
    viewport: { width: innerWidth, height: innerHeight },
    footer: rect(footer).toJSON(),
    buttons: [...footer.querySelectorAll(':scope > button')].map(box),
    add: { ...box(add), touch: touch(add, 17.5) },
    rows: rows.map((row) => {
      const handle = row.querySelector('[aria-label^="Reorder model"]');
      const remove = row.querySelector('[aria-label^="Remove model"]');
      return {
        row: box(row),
        chip: box(row.querySelector('.mx-pick')),
        handle: { ...box(handle), touch: touch(handle, 17.5) },
        remove: { ...box(remove), touch: touch(remove, 17.5) },
      };
    }),
  };
};

const overlaps = (a, b) =>
  a.left < b.right - 0.5 && b.left < a.right - 0.5 && a.top < b.bottom - 0.5 && b.top < a.bottom - 0.5;

test('the phone agent editor: one footer ladder at one height, and chain controls as row icon buttons', async (t) => {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  const shots = process.env.MIXDOG_QA_DIR || '';
  if (shots) mkdirSync(shots, { recursive: true });
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: PAGE },
      bundle: true,
      write: false,
      outfile: 'agent-editor-phone-layout.js',
      loader: { '.jpg': 'dataurl', '.png': 'dataurl', '.svg': 'dataurl', '.woff': 'dataurl', '.woff2': 'dataurl' },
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
          '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css"; @import "./mobile-web-runtime.css";',
      },
      outfile: 'agent-editor-phone-layout.css',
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
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  const load = async ({ phone, width, height }) => {
    if (phone) await page.setUserAgent(ANDROID_UA);
    await page.setViewport({ width, height, deviceScaleFactor: 2, isMobile: phone, hasTouch: phone });
    await page.setContent(
      `<!doctype html><html data-mixdog-theme="dark"${phone ? ' data-mixdog-mobile-tabs' : ''}><head><meta name="viewport" content="width=device-width, initial-scale=1"></head><body style="margin:0"><div id="root"></div></body></html>`
    );
    for (const file of [...styles.outputFiles, ...bundle.outputFiles.filter((f) => f.path.endsWith('.css'))])
      await page.addStyleTag({ content: file.text });
    await page.addScriptTag({ content: bundle.outputFiles.find((file) => file.path.endsWith('.js')).text });
    await page.waitForSelector('.mx-dialog-card .route-chain-row:nth-child(3) [aria-label^="Remove model"]');
    await page.evaluate(async () => {
      await document.fonts.ready;
      await Promise.allSettled(
        document
          .getAnimations()
          .filter((animation) => animation.effect?.getComputedTiming().endTime !== Number.POSITIVE_INFINITY)
          .map((animation) => animation.finished)
      );
    });
  };

  for (const width of [375, 412]) {
    const tag = `phone ${width}`;
    await load({ phone: true, width, height: 915 });
    const m = await page.evaluate(measure);
    if (shots) await page.screenshot({ path: join(shots, `agent-editor-phone-${width}.png`) });

    // Footer: Delete, Cancel, Save at one height, side by side.
    const [remove, cancel, save] = m.buttons;
    assert.deepEqual(
      m.buttons.map((button) => button.label),
      ['Delete', 'Cancel', 'Save'],
      `${tag}: the footer holds Delete, Cancel, Save`
    );
    for (const button of m.buttons) {
      assert.ok(button.height >= 44, `${tag}: ${button.label} takes the 44dp action tier (${button.height})`);
      assert.ok(Math.abs(button.height - save.height) < 0.5, `${tag}: ${button.label} stands at Save's height`);
      assert.ok(Math.abs(button.cy - save.cy) < 0.5, `${tag}: ${button.label} sits on Save's line`);
      assert.ok(
        button.left >= m.footer.left - 0.5 && button.right <= m.footer.right + 0.5,
        `${tag}: inside the footer`
      );
      assert.ok(button.right <= m.viewport.width && button.bottom <= m.viewport.height, `${tag}: on screen`);
    }
    for (const [a, b] of [
      [remove, cancel],
      [cancel, save],
      [remove, save],
    ])
      assert.ok(!overlaps(a, b), `${tag}: ${a.label} and ${b.label} do not overlap`);
    assert.ok(remove.right < cancel.left && cancel.right < save.left, `${tag}: Delete, Cancel, Save in order`);
    assert.notEqual(cancel.background, save.background, `${tag}: Cancel is not dressed as the primary`);

    // A press shows, and the hover a tap leaves behind does not.
    for (const [name, control] of [
      ['Cancel', '.mx-dialog-foot .is-quiet'],
      ['×', '.route-chain-row [aria-label^="Remove model"]'],
    ]) {
      const fill = () =>
        page.$eval(control, async (button) => {
          await Promise.allSettled(button.getAnimations().map((animation) => animation.finished));
          return getComputedStyle(button).backgroundColor;
        });
      const rest = await fill();
      await (await page.$(control)).hover();
      await page.mouse.down();
      assert.notEqual(await fill(), rest, `${tag}: a pressed ${name} washes`);
      await page.evaluate(() =>
        addEventListener('click', (event) => event.stopPropagation(), { capture: true, once: true })
      );
      await page.mouse.up();
      assert.equal(await page.$eval(control, (button) => button.matches(':hover')), true);
      assert.equal(await fill(), rest, `${tag}: a released ${name} rests under the stuck hover`);
    }

    // Model chain: each row's grip and × beside its field, the button that adds a model over them.
    for (const [name, control] of [
      ['+', m.add],
      ...m.rows.flatMap((row, index) => [
        [`grip ${index + 1}`, row.handle],
        [`× ${index + 1}`, row.remove],
      ]),
    ])
      assert.ok(control.touch, `${tag}: ${name} takes a 36dp touch (${JSON.stringify(control)})`);
    assert.ok(
      m.add.bottom <= m.rows[0].row.top && Math.abs(m.add.right - m.rows[0].row.right) <= 1,
      `${tag}: + stands over the rows, at their end (${JSON.stringify([m.add, m.rows[0].row])})`
    );
    for (const [index, row] of m.rows.entries()) {
      assert.ok(Math.abs(row.handle.cy - row.chip.cy) <= 1, `${tag}: grip ${index + 1} centred on its chip`);
      assert.ok(Math.abs(row.remove.cy - row.chip.cy) <= 1, `${tag}: × ${index + 1} centred on its chip`);
      assert.ok(
        row.chip.left >= row.handle.right && row.remove.left >= row.chip.right,
        `${tag}: row ${index + 1} order`
      );
      // The chip is the row's field: it runs up to the × instead of hugging its text.
      assert.ok(
        row.remove.left - row.chip.right <= 12,
        `${tag}: chip ${index + 1} fills its row (${JSON.stringify(row)})`
      );
      assert.ok(Math.abs(row.remove.right - m.add.right) <= 1, `${tag}: × ${index + 1} lines up under the +`);
    }
  }

  // Desktop keeps its compact footer: Delete alone on the left, Cancel and Save together on the right.
  await load({ phone: false, width: 1280, height: 900 });
  const d = await page.evaluate(measure);
  if (shots) await page.screenshot({ path: join(shots, 'agent-editor-desktop.png') });
  const [deleteDesk, cancelDesk, saveDesk] = d.buttons;
  for (const button of d.buttons)
    assert.equal(button.height, saveDesk.height, `desktop: ${button.label} at Save's height`);
  assert.notEqual(cancelDesk.background, saveDesk.background, 'desktop: Cancel is not dressed as the primary');
  assert.ok(cancelDesk.left - deleteDesk.right > 100, 'desktop: Delete stays alone on the left edge');
  assert.ok(saveDesk.left - cancelDesk.right < 10, 'desktop: Cancel and Save stay together on the right');
  assert.deepEqual(errors, []);
});
