// Real pointer and touch input over the usage flyout and the Providers page in
// Chrome: who gets the click after a drag, and which touch scrolls, are the browser's.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import puppeteer from 'puppeteer-core';
import { launchPuppeteerBrowser } from '../../../../src/runtime/shared/browser-launch.mjs';
import { appStyles } from './test-support/app-styles.mjs';
import { build } from './test-support/cached-build.mjs';

const noLazyChunks = {
  name: 'no-lazy-chunks',
  setup(builder) {
    builder.onResolve({ filter: /.*/ }, (args) =>
      args.kind === 'dynamic-import' ? { path: args.path, external: true } : null
    );
  },
};

const HARNESS = `
  import "./process-shim";
  import "./ui/tokens.css";
  import { createRoot } from "react-dom/client";
  import { ProvidersPanel } from "./settings/provider-panel";
  import { SidebarUsage } from "./SidebarUsage";
  import { installTouchGestures } from "./touch-gestures";
  import { publishUsageDashboard } from "./usage-dashboard-store";

  installTouchGestures();
  const host = { order: ["researcher"], opened: 0 };
  window.host = host;
  window.mixdogDesktop = {
    invokeCapability: async ({ capability, args }) => {
      if (capability === "setBotOrder") host.order = args[0];
      return { value: { order: host.order } };
    },
  };
  const ids = ["openai-oauth", "anthropic-oauth", "grok-oauth", "cursor-oauth"];
  const windows = [{ label: "5H", usedPct: 12 }, { label: "7D", usedPct: 40 }];
  const dashboard = { rows: ids.map((id) => ({ id, group: "oauth", authenticated: true, windows })) };
  const api = {
    async invokeCapability({ capability, args }) {
      if (capability === "getUsageDashboard") return { value: dashboard };
      if (capability !== "getProviderAccounts") return { value: {} };
      const accounts = ids.includes(args[0])
        ? [{ id: args[0] + "-1", label: "Account 1", authenticated: true, usage: { windows } }]
        : [];
      return { value: { selectedId: accounts[0]?.id ?? null, accounts } };
    },
  };
  publishUsageDashboard(dashboard);
  const setup = {
    oauth: [...ids, "mimo-oauth", "devin-oauth"].map((id) => ({ id, name: id })),
    api: ["OpenRouter", "Gemini API", "xAI API"].map((name) => ({ id: name, name })),
  };
  createRoot(document.getElementById("root")).render(
    <>
      <div className="rail-usage-popup" data-state="open" style={{ width: 328, maxHeight: 360 }}>
        <SidebarUsage api={api} onOpenStats={() => (host.opened += 1)} />
      </div>
      <div className="mixdog-settings-v2 capability-settings-content" style={{ width: 650, margin: "20px 0 0 420px" }}>
        <ProvidersPanel api={api} pending="" run={async () => undefined} confirm={() => {}}
          data={{ providerSetup: setup, __loadedSections: ["providerSetup"] }} />
      </div>
    </>
  );
`;

let browser;
let content;
test.before(async () => {
  const assets = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl', '.png': 'dataurl' };
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir: fileURLToPath(new URL('.', import.meta.url)), loader: 'tsx', contents: HARNESS },
      bundle: true,
      write: false,
      logLevel: 'error',
      format: 'iife',
      jsx: 'automatic',
      outdir: 'provider-order',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://mixdog.test/assets/index.js"' },
      loader: { ...assets, '.jpg': 'dataurl', '.webm': 'file' },
      plugins: [noLazyChunks],
    }),
    appStyles(),
  ]);
  const text = (type) => bundle.outputFiles.filter((file) => file.path.endsWith(type)).map((file) => file.text);
  content = { css: [styles, ...text('.css')].join('\n'), js: text('.js').join('\n') };
  browser = await launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
});
test.after(() => browser?.close());

// Set MIXDOG_QA_DIR to keep the screenshots.
const shots = process.env.MIXDOG_QA_DIR || '';
if (shots) mkdirSync(shots, { recursive: true });

async function openPage(t, { phone = false, touch = phone } = {}) {
  const page = await browser.newPage();
  t.after(() => page.close());
  await page.setViewport({ width: 1200, height: 1500, isMobile: phone, hasTouch: touch });
  await page.setRequestInterception(true);
  page.on('request', (request) =>
    request.respond({
      contentType: 'text/html',
      body: `<!doctype html><html data-mixdog-theme="basic"${phone ? ' data-mixdog-mobile-tabs' : ''}><head>
        <meta name="viewport" content="width=device-width"></head><body><div id="root"></div></body></html>`,
    })
  );
  await page.goto('http://mixdog.test/');
  await page.addStyleTag({ content: content.css });
  await page.addScriptTag({ content: content.js });
  await page.waitForSelector('[data-account-provider="cursor-oauth"] .provider-accounts-list > li');
  await page.waitForSelector('[data-usage-provider="cursor"]');
  await page.evaluate(() => document.fonts.ready);
  // The flyout opens with a scale: positions read before it ends are not the resting ones.
  await page.$eval('.rail-usage-popup', (popup) => Promise.all(popup.getAnimations().map(({ finished }) => finished)));
  const ids = (selector, attribute) =>
    page.$$eval(selector, (nodes, name) => nodes.map((node) => node.getAttribute(name)), attribute);
  return {
    page,
    /** Whether the text of an element can be selected. */
    selectable: (selector) => page.$eval(selector, (node) => getComputedStyle(node).userSelect !== 'none'),
    usage: () => ids('.sidebar-usage-row', 'data-usage-provider'),
    cards: () => ids('[data-account-provider]', 'data-account-provider'),
    host: () => page.evaluate(() => window.host),
    shot: (name) => (shots ? page.screenshot({ path: join(shots, `${name}.png`) }) : undefined),
    /** The middle of an element, on screen. */
    at: (selector) =>
      page.$eval(selector, (node) => {
        const box = node.getBoundingClientRect();
        return { x: box.left + box.width / 2, y: box.top + box.height / 2, left: box.left, top: box.top };
      }),
    /** Waits for the line at `[side, provider]` (null: none), then reads what else marks the drag: whose place is empty,
     *  what is held and where, and what the drag selected. A card names its provider on the section inside it. */
    marks: async (attribute, line) => {
      await page.waitForFunction(
        (name, expected) => {
          const lines = [...document.querySelectorAll('[data-drop-position]')].map((node) => {
            const named = node.hasAttribute(name) ? node : node.querySelector(`[${name}]`);
            return `${node.dataset.dropPosition} ${named?.getAttribute(name)}`;
          });
          return lines.join() === (expected ?? '');
        },
        {},
        attribute,
        line
      );
      return page.evaluate(
        (name) => ({
          gaps: [...document.querySelectorAll('[data-reordering][data-lifted]')].map((node) =>
            (node.hasAttribute(name) ? node : node.querySelector(`[${name}]`))?.getAttribute(name)
          ),
          held: [...document.querySelectorAll('.drag-lift-item')].map((item) => {
            const box = item.getBoundingClientRect();
            const named = item.hasAttribute(name) ? item : item.querySelector(`[${name}]`);
            return [named?.getAttribute(name), Math.round(box.left), Math.round(box.top)];
          }),
          selected: String(getSelection()),
        }),
        attribute
      );
    },
  };
}

const USAGE_NAME = (key) => `[data-usage-provider="${key}"] .sidebar-usage-line > b`;
const CARD_NAME = (id) => `[data-account-provider="${id}"] .provider-accounts-heading > b`;

test('a mouse drag on a name line moves the whole provider in both lists, and only a plain click opens it', async (t) => {
  const { page, selectable, usage, cards, host, at, marks, shot } = await openPage(t);
  await shot('1-rest');
  const cursorAt = (selector) => page.$eval(selector, (node) => getComputedStyle(node).cursor);
  assert.equal(await cursorAt('.sidebar-usage-line'), 'auto');
  assert.equal(await cursorAt('.provider-accounts-heading'), 'auto');
  assert.equal(await selectable(USAGE_NAME('codex')), true);

  const codex = await at(USAGE_NAME('codex'));
  const grok = await at(USAGE_NAME('grok'));
  const block = await at('[data-usage-provider="codex"]');
  await page.mouse.click(codex.x, codex.y);
  assert.equal((await host()).opened, 1);

  // Cancelled over its own name: the release there is no click.
  await page.mouse.move(codex.x, codex.y);
  await page.mouse.down();
  await page.mouse.move(codex.x, codex.y + 8);
  await page.keyboard.press('Escape');
  await page.mouse.up();
  assert.equal((await host()).opened, 1);

  await page.mouse.move(codex.x, codex.y);
  await page.mouse.down();
  await page.mouse.move(codex.x, grok.y + 30, { steps: 8 });
  // Its place stays; the provider follows the pointer from where it was grabbed and the line stands where a release
  // puts it.
  assert.deepEqual(await marks('data-usage-provider', 'after grok'), {
    gaps: ['codex'],
    held: [['codex', Math.round(block.left), Math.round(block.top + grok.y + 30 - codex.y)]],
    selected: '',
  });
  assert.deepEqual(await at(USAGE_NAME('codex')), codex);
  assert.deepEqual(await at(USAGE_NAME('grok')), grok);
  await shot('2-usage-drag');
  await page.mouse.move(codex.x + 400, grok.y + 30);
  assert.equal((await marks('data-usage-provider', null)).held.length, 1, 'beside the list there is no line');
  await page.mouse.move(codex.x, grok.y + 30);
  await marks('data-usage-provider', 'after grok');
  await page.mouse.up();
  assert.deepEqual(await marks('data-usage-provider', null), { gaps: [], held: [], selected: '' });
  assert.deepEqual(await usage(), ['claude', 'grok', 'codex', 'cursor']);
  assert.deepEqual(await cards(), ['anthropic-oauth', 'grok-oauth', 'openai-oauth', 'cursor-oauth']);
  assert.equal((await host()).opened, 1, 'the release of a drag opens nothing');

  const first = await at(CARD_NAME('anthropic-oauth'));
  const last = await at(CARD_NAME('cursor-oauth'));
  await page.mouse.move(last.x, last.y);
  await page.mouse.down();
  await page.mouse.move(last.x, first.y, { steps: 8 });
  assert.deepEqual((await marks('data-account-provider', 'before anthropic-oauth')).gaps, ['cursor-oauth']);
  await shot('3-card-drag');
  await page.mouse.up();
  assert.deepEqual(await cards(), ['cursor-oauth', 'anthropic-oauth', 'grok-oauth', 'openai-oauth']);
  assert.deepEqual(await usage(), ['cursor', 'claude', 'grok', 'codex']);
  assert.equal((await host()).order[0], 'researcher');
  await shot('4-after');
});

test('a flick that leaves the name line with its first move lifts the provider and selects no text', async (t) => {
  const { page, usage, cards, host, at, marks } = await openPage(t);
  for (const [attribute, held, over, line] of [
    ['data-usage-provider', USAGE_NAME('codex'), USAGE_NAME('grok'), 'after grok'],
    ['data-account-provider', CARD_NAME('cursor-oauth'), CARD_NAME('anthropic-oauth'), 'before anthropic-oauth'],
  ]) {
    const [from, to] = [await at(held), await at(over)];
    await page.mouse.move(from.x, from.y);
    await page.mouse.down();
    await page.mouse.move(to.x, to.y);
    const { held: lifted, selected } = await marks(attribute, line);
    assert.deepEqual([lifted.length, selected], [1, '']);
    // Beside both lists, over the empty end of the page.
    await page.mouse.move(1190, to.y + 500);
    assert.equal((await marks(attribute, null)).selected, '');
    await page.mouse.move(to.x, to.y);
    await marks(attribute, line);
    await page.mouse.up();
    assert.equal((await marks(attribute, null)).selected, '');
  }
  assert.deepEqual(await usage(), ['cursor', 'claude', 'grok', 'codex']);
  assert.deepEqual(await cards(), ['cursor-oauth', 'anthropic-oauth', 'grok-oauth', 'openai-oauth']);
  assert.equal((await host()).opened, 0);
});

const fingersOn = async (page) => {
  const cdp = await page.createCDPSession();
  return (type, ...points) =>
    cdp.send('Input.dispatchTouchEvent', { type, touchPoints: points.map(([x, y], id) => ({ x, y, id })) });
};

// A tablet is no phone layout, yet its long-press must not select the name it lifts.
test('where a finger can press, a held name line selects nothing', async (t) => {
  const { selectable } = await openPage(t, { touch: true });
  assert.equal(await selectable(USAGE_NAME('codex')), false);
  assert.equal(await selectable(CARD_NAME('openai-oauth')), false);
});

test('on a phone a swipe over a name line scrolls the list', async (t) => {
  const { page, usage, at } = await openPage(t, { phone: true });
  const touch = await fingersOn(page);
  const claude = await at(USAGE_NAME('claude'));
  await touch('touchStart', [claude.x, claude.y]);
  for (let step = 1; step <= 6; step += 1) await touch('touchMove', [claude.x, claude.y - step * 12]);
  await touch('touchEnd');
  await page.waitForFunction(() => document.querySelector('.rail-usage-popup').scrollTop > 20);
  assert.deepEqual(await usage(), ['codex', 'claude', 'grok', 'cursor']);
});

test('on a phone a finger held still on a name line picks the provider up, and the list holds still, a second finger or not', async (t) => {
  const { page, usage, host, at, marks, shot } = await openPage(t, { phone: true });
  const touch = await fingersOn(page);
  const scrolled = () => page.$eval('.rail-usage-popup', (popup) => popup.scrollTop);
  const claude = await at(USAGE_NAME('claude'));
  await touch('touchStart', [claude.x, claude.y]);
  await page.waitForSelector('[data-usage-provider="claude"][data-reordering]');
  assert.deepEqual((await marks('data-usage-provider', null)).gaps, ['claude'], 'held at its own place: no line');
  const block = await at('[data-usage-provider="claude"]');
  const codex = await at(USAGE_NAME('codex'));
  const other = await at(USAGE_NAME('grok'));
  await touch('touchStart', [claude.x, claude.y], [other.x, other.y]);
  for (let step = 1; step <= 6; step += 1) {
    const y = claude.y + ((codex.y - claude.y) * step) / 6;
    await touch('touchMove', [claude.x, y], [other.x, other.y - step * 12]);
  }
  assert.deepEqual(await marks('data-usage-provider', 'before codex'), {
    gaps: ['claude'],
    held: [['claude', Math.round(block.left), Math.round(block.top + codex.y - claude.y)]],
    selected: '',
  });
  await shot('5-phone-drag');
  await touch('touchEnd');
  await page.waitForFunction(() => document.querySelector('.sidebar-usage-row').dataset.usageProvider === 'claude');
  assert.deepEqual(await usage(), ['claude', 'codex', 'grok', 'cursor']);
  assert.equal(await scrolled(), 0, 'the list held still under the finger');
  assert.equal((await host()).opened, 0);

  // Esc leaves nothing marked, and the finger still down moves nothing.
  const held = await at(USAGE_NAME('claude'));
  const below = await at(USAGE_NAME('codex'));
  await touch('touchStart', [held.x, held.y]);
  await page.waitForSelector('[data-usage-provider="claude"][data-reordering]');
  await touch('touchMove', [held.x, below.y]);
  await marks('data-usage-provider', 'after codex');
  await page.keyboard.press('Escape');
  assert.deepEqual(await marks('data-usage-provider', null), { gaps: [], held: [], selected: '' });
  await touch('touchEnd');
  assert.deepEqual(await usage(), ['claude', 'codex', 'grok', 'cursor']);
});
