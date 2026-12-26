import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import { usageSnapshot } from './test-support/usage-stats-fixture.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

// Vite gives every dynamic import its own chunk, so a surface only loads what
// it opens. esbuild cannot code-split an `iife` bundle, so it inlines those
// chunks instead — for this surface that dragged in the editor chunk, and with
// it Monaco, 16MB of editor sources and Monaco's `?worker` imports, a Vite-only
// suffix esbuild has no way to resolve. Holding the dynamic-import boundary
// external reproduces the graph this surface really loads: token usage opens no
// editor, and a lazy module it did need would surface as a renderer error.
const lazyChunkBoundary = {
  name: 'lazy-chunk-boundary',
  setup(pluginBuild) {
    pluginBuild.onResolve({ filter: /.*/ }, (args) =>
      args.kind === 'dynamic-import' ? { path: args.path, external: true } : null
    );
  },
};

const LONG_MODEL = 'claude-sonnet-4-6-with-a-very-long-model-identifier';

// A subscription answer built by hand: a model in both modes and a long Fast-only one, in one five-hour window.
function quotaAnswer() {
  const minute = 60_000;
  const opened = new Date(2026, 8, 30, 13).getTime();
  const resetAt = opened + 5 * 60 * minute;
  const viewedAt = opened + 2 * 60 * minute;
  const route = (model, fields = {}) => ({
    model,
    consumed: 3,
    turns: 1,
    input: 100000,
    output: 300,
    cacheRead: 0,
    tokens: 100300,
    costUsd: 1,
    outputTokensPerSecond: 150,
    ...fields,
  });
  const models = [
    route('claude-opus-5-5'),
    route('claude-opus-5-5', { speedTier: 'fast', output: 600, tokens: 100600, outputTokensPerSecond: 300 }),
    route(LONG_MODEL, { speedTier: 'fast' }),
  ];
  const domain = { fromMs: opened, toMs: resetAt };
  return {
    generatedAt: viewedAt,
    view: 'window',
    selection: { provider: 'anthropic-oauth', account: 'default', label: '5H' },
    subscriptions: [
      {
        provider: 'anthropic-oauth',
        account: 'default',
        accountLabel: 'Account 1',
        accountRank: 0,
        accountInRoster: true,
        windows: ['5H'],
      },
    ],
    period: domain,
    domain,
    focus: { usedPct: 10, resetAt, startMs: opened, endMs: resetAt, current: true, peak: 10 },
    summary: { consumed: 9, costUsd: 3 },
    totals: { turns: 3, input: 300000, output: 1200, tokens: 301500, costUsd: 3 },
    points: [
      [opened, 0, 1],
      [viewedAt, 10, 1],
    ],
    models,
    modelSeries: [],
    slots: [],
  };
}
// The same subscription with use from outside Mixdog, use nothing could assign,
// and two history pages: its current week, forecast to max out tomorrow, and a
// maxed-out week across New Year, then an older maxed-out one, all at large
// values.
function phoneQuotaAnswer() {
  const answer = quotaAnswer();
  const startMs = new Date(2026, 8, 30, 13).getTime();
  const endMs = new Date(2026, 9, 7, 13).getTime();
  const tomorrow = new Date(2026, 9, 1, 21, 40).getTime();
  const newYear = new Date(2025, 11, 28, 8).getTime();
  const week = (key, from, extra) => ({
    key,
    startMs: from,
    endMs: from + 7 * 24 * 60 * 60_000,
    peak: 100,
    exhaustedAt: from + 90 * 60_000,
    costUsd: 12345.67,
    costPerPercent: 124.71,
    ...extra,
  });
  const large = { turns: 123456, tokens: 3.5e9, costUsd: 12345.67, outputTokensPerSecond: 1234, consumed: 39.5 };
  return {
    ...answer,
    models: answer.models.map((model) => ({ ...model, ...large })),
    totals: { ...answer.totals, ...large },
    outside: 4,
    unattributed: 0.3,
    summary: { ...answer.summary, consumed: 99.5, costUsd: 12345.67, outsideCostUsd: 12345.67 },
    forecast: { exhaustAt: tomorrow },
    windows: [
      week('week', startMs, { endMs, current: true, peak: 80, exhaustedAt: null }),
      week('new-year', newYear, { exhaustedAt: new Date(2025, 11, 31, 14, 20).getTime() }),
    ],
    page: 0,
    pageCount: 2,
    olderPage: { windows: [week('older', new Date(2026, 8, 23, 12, 50).getTime())], page: 1, pageCount: 2 },
  };
}

let built;
function buildSurface() {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  built ??= Promise.all([
    build({
      stdin: {
        resolveDir,
        loader: 'tsx',
        contents: `
          import "./process-shim";
          import React from "react";
          import { flushSync } from "react-dom";
          import { createRoot } from "react-dom/client";
          import { CommandSurface } from "./CommandSurface";
          import { focusQuotaUsage, writeUsageSurfaceMode } from "./usage-surface-mode";
          import { initUiLanguage } from "./i18n";
          // The shipped UI font, so every OS measures the same column widths.
          import "pretendard/dist/web/variable/pretendardvariable-dynamic-subset.css";

          // Each render commits before it returns. Otherwise the previous
          // width's rows (a name tapped open there) still satisfy the row wait
          // and get measured in place of the new render.
          let generation = 0;
          // A history question names its page and no view; the second page is
          // the answer's olderPage. All answers with its own view and no dates.
          // A held render answers only once window.releaseQuota() is called, so
          // the loading frame can be measured.
          window.renderQuota = (value, held = false) => {
            focusQuotaUsage("anthropic-oauth");
            const answer = (question) => {
              if (question.page === 1 && !question.view) return { ...value, ...value.olderPage };
              if (question.view === "year") return { ...value, view: "year", period: {} };
              return value;
            };
            let release = () => {};
            const gate = held ? new Promise((resolve) => { release = resolve; }) : null;
            window.releaseQuota = () => release();
            const api = {
              invokeCapability: async ({ args: [question = {}] = [] }) => {
                if (gate) await gate;
                return { value: answer(question) };
              },
            };
            flushSync(() =>
              root.render(<CommandSurface key={"quota" + generation++} surface="stats" open onClose={() => {}} api={api} />)
            );
          };
          // The page has no storage, so the language arrives as the test override.
          window.useLanguage = (language, catalog) => {
            globalThis.process.env.MIXDOG_UI_LANGUAGE = language;
            return initUiLanguage(async () => ({ default: catalog }));
          };
          const root = createRoot(document.getElementById("root"));
          const period = ${JSON.stringify(usageSnapshot('hour').period)};
          window.renderStats = () => {
            writeUsageSurfaceMode("tokens");
            const route = {
              turns: 195, sessions: 4, input: 234000, output: 56000, tokens: 1234000,
              cacheRead: 9000000, cacheWrite: 100000, cacheTokens: 9100000, costUsd: 12.34,
              costCoverage: 1, costKnownTurns: 195, share: 1, cacheHitRate: 0.93,
              outputTokensPerSecond: 93,
            };
            const model = (name, extra = {}) => ({ ...route, model: name, ...extra });
            const provider = {
              ...route, provider: "anthropic-oauth", providerKind: "oauth",
              models: [
                model("claude-opus-5-5"),
                model("claude-opus-5-5", { fast: true, outputTokensPerSecond: 148 }),
                model("claude-sonnet-4-6-with-a-very-long-model-identifier", { fast: true }),
              ],
            };
            const value = {
              period, range: { days: period.days, firstDay: "2026-09-01" },
              totals: route, providers: [provider], daily: [], hourly: [], coverage: {},
            };
            const api = { invokeCapability: () => Promise.resolve({ value }) };
            flushSync(() => root.render(<CommandSurface surface="stats" open onClose={() => {}} api={api} />));
          };
          // The request log, opened from its tab: long names, a fallback pair and earlier days.
          window.renderRequests = () => {
            const now = Date.now();
            const request = (index, fields) => ({
              id: "request-" + index, ts: now - index * 9 * 60 * 60_000, provider: "anthropic", model: "claude-opus-5-5",
              sessionTitle: "A session title long enough to run past the edge of a phone screen",
              input: 123456, cacheRead: 4567, cacheWrite: 890, output: 7890, tokens: 136803, costUsd: 12.34,
              durationMs: 87654, status: "completed", ...fields,
            });
            const requests = [
              request(0, { model: "claude-sonnet-4-6-with-a-very-long-model-identifier" }),
              request(1, { status: "substituted", requestedModel: "gpt-6-astra-with-a-long-name", requestedProvider: "openai" }),
              request(2, { status: "failed", costUsd: 0.0073 }),
              request(3, {}),
            ];
            const answer = { requests, generatedAt: now, period: {}, models: ["claude-opus-5-5"] };
            const api = {
              invokeCapability: ({ capability }) =>
                Promise.resolve({ value: capability === "getUsageRequests" ? answer : { totals: {}, providers: [], period: {} } }),
            };
            flushSync(() =>
              root.render(<CommandSurface key={"requests" + generation++} surface="stats" open onClose={() => {}} api={api} />)
            );
            document.querySelectorAll('.command-surface [role="tab"]')[2].click();
          };
        `,
      },
      bundle: true,
      write: false,
      outfile: 'usage-stats-speed-layout.js',
      format: 'iife',
      jsx: 'automatic',
      loader: { '.woff2': 'dataurl' },
      define: {
        'process.env.NODE_ENV': '"production"',
        'import.meta.url': '"http://mixdog.test/assets/index.js"',
      },
      plugins: [lazyChunkBoundary],
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents:
          '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css";',
      },
      outfile: 'usage-stats-speed-layout.css',
      bundle: true,
      write: false,
      loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' },
    }),
  ]);
  return built;
}

async function openSurface(t) {
  const [bundle, styles] = await buildSurface();
  const page = await freshPage(t);
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.setContent('<!doctype html><html><head></head><body><div id="root"></div></body></html>');
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  for (const file of bundle.outputFiles.filter((file) => file.path.endsWith('.css'))) {
    await page.addStyleTag({ content: file.text });
  }
  await page.addScriptTag({ content: bundle.outputFiles.find((file) => file.path.endsWith('.js')).text });
  return { page, errors };
}

test('TOK/S, Share and every kept column of the subscription table fit 375px and 390px; a Fast row keeps its marker', async (t) => {
  const quota = quotaAnswer();
  const { page, errors } = await openSurface(t);

  const measure = () =>
    page.evaluate(async () => {
      const table = document.querySelector('.stats-table');
      await document.fonts.load('14px "Pretendard Variable"', table.textContent);
      await document.fonts.ready;
      const rect = (node) => node.getBoundingClientRect();
      const headers = [...table.querySelectorAll('thead th')].map((th) => ({
        text: th.textContent,
        shown: rect(th).width > 0,
        width: Math.round(rect(th).width),
      }));
      const wrap = table.parentElement;
      const rows = [...table.querySelectorAll('.stats-model-row')]
        .filter((row) => row.cells.length > 3)
        .map((row) => {
          const name = row.cells[0];
          const label = name.querySelector('.usage-model-name');
          const fast = name.querySelector('.usage-model-fast');
          return {
            name: name.textContent,
            title: name.title,
            truncated: label.scrollWidth > label.clientWidth + 1,
            nameWidth: Math.round(rect(name).width),
            fastInside: fast ? rect(fast).width > 0 && rect(fast).right <= rect(name).right + 0.5 : null,
            fastText: fast?.textContent ?? null,
            shown: [...row.cells].map((cell) => rect(cell).width > 0),
            right: rect(row.cells[row.cells.length - 1]).right,
          };
        });
      const bars = [...table.querySelectorAll('.stats-provider-cell')].map((cell) => ({
        barRight: rect(cell.querySelector('.stats-share')).right,
        cellRight: rect(cell).right - Number.parseFloat(getComputedStyle(cell).paddingRight),
      }));
      return {
        fontLoaded: document.fonts.check('14px "Pretendard Variable"', table.textContent),
        bars,
        headers,
        rows,
        tableWidth: Math.round(rect(table).width),
        wrapClientWidth: wrap.clientWidth,
        wrapScrollWidth: wrap.scrollWidth,
        pageOverflow: document.documentElement.scrollWidth - document.documentElement.clientWidth,
        viewport: window.innerWidth,
      };
    });
  const rowCount = 3;
  for (const width of [375, 390, 1160]) {
    await page.setViewport({ width, height: 844 });
    await page.evaluate((mobile) => {
      document.documentElement.toggleAttribute('data-mixdog-mobile-tabs', mobile);
    }, width < 681);
    await page.evaluate((value) => window.renderQuota(value), quota);
    await page
      .waitForFunction(
        (count) => document.querySelectorAll('.stats-table .stats-model-row td.stats-model-cell').length >= count,
        { timeout: 5000 },
        rowCount
      )
      .catch(async (error) => {
        throw new Error(
          `${error.message}: ${await page.evaluate(() => document.body.innerText.slice(0, 600))} ${errors}`
        );
      });
    const layout = await measure();
    const label = `at ${width}px`;
    assert.ok(layout.fontLoaded, `the shipped UI font is loaded ${label}`);
    const fastRows = layout.rows.filter((row) => row.fastText !== null);
    assert.ok(fastRows.length >= 2, `Fast rows are listed ${label}`);
    for (const row of fastRows) {
      assert.ok(row.fastInside, `the Fast marker stays inside the name cell ${label}: ${row.name}`);
      assert.match(row.fastText, /·\s*Fast/, `the Fast marker reads · Fast ${label}`);
      assert.match(row.title, /Fast/, `the full Fast name stays in the title ${label}`);
    }
    assert.ok(
      layout.rows.every((row) => row.title.length >= row.name.replace(/…$/, '').length - 1),
      `the title keeps the full name ${label}`
    );
    assert.ok(
      layout.rows.every((row) => row.shown[1] && row.shown[2] && row.shown[3] && row.shown[row.shown.length - 1]),
      `Share, requests, TOK/S and value cells are all shown ${label}`
    );
    assert.ok(
      layout.wrapScrollWidth <= layout.wrapClientWidth + 1,
      `table does not scroll sideways ${label}: ${JSON.stringify(layout)}`
    );
    assert.ok(layout.pageOverflow <= 0, `page does not overflow ${label}`);
    assert.ok(
      layout.rows.every((row) => row.right <= layout.viewport + 0.5),
      `rows stay on screen ${label}`
    );
    const longRow = layout.rows.find((row) => /very.long/i.test(row.title));
    const folded = layout.headers.filter((header) => !header.shown).length;
    if (width < 681) {
      assert.ok(folded >= 2, `other optional columns still fold ${label}`);
      assert.ok(longRow?.truncated, `a long model name truncates with an ellipsis ${label}`);
      assert.ok(
        layout.bars.length > 0 && layout.bars.every((bar) => bar.barRight <= bar.cellRight + 0.5),
        `the provider share bar stays inside its cell ${label}: ${JSON.stringify(layout.bars)}`
      );
      // A tap, then Enter on the next focused cell, unclips the name in place.
      const reveal = async (index, act) => {
        const cell = (await page.$$('.stats-table .stats-model-cell .usage-model-toggle'))[index];
        await act(cell);
        return page.evaluate((i) => {
          const cell = document.querySelectorAll('.stats-table .stats-model-cell')[i];
          const name = cell.querySelector('.usage-model-name');
          const fast = cell.querySelector('.usage-model-fast');
          return {
            text: name.textContent,
            expanded: cell.querySelector('button').getAttribute('aria-expanded'),
            unclipped: name.scrollWidth <= name.clientWidth + 1,
            fastVisible: fast ? fast.getBoundingClientRect().right <= cell.getBoundingClientRect().right + 0.5 : null,
            overflow:
              document.querySelector('.stats-table').parentElement.scrollWidth -
              document.querySelector('.stats-table').parentElement.clientWidth,
          };
        }, index);
      };
      const longIndex = layout.rows.indexOf(longRow);
      const tapped = await reveal(longIndex, (cell) => cell.tap());
      assert.equal(tapped.expanded, 'true', `tapping a name expands it ${label}`);
      assert.ok(tapped.unclipped, `the tapped name shows in full ${label}`);
      assert.ok(tapped.fastVisible, `the Fast marker stays visible when expanded ${label}`);
      assert.ok(tapped.overflow <= 1, `expanding does not scroll the table sideways ${label}`);
      assert.match(tapped.text, /very.long/i);
      const keyed = await reveal(1, async (cell) => {
        await cell.focus();
        await page.keyboard.press('Enter');
      });
      assert.equal(keyed.expanded, 'true', `Enter expands a focused name ${label}`);
      assert.ok(keyed.unclipped, `the keyboard-expanded name shows in full ${label}`);
      await page.keyboard.press('Enter');
    } else {
      assert.equal(folded, 0, `every column shows on a wide screen ${label}`);
      const chrome = await page.evaluate(() => ({
        buttons: document.querySelectorAll('.stats-model-cell button, .stats-model-cell [aria-expanded]').length,
        focusable: document.querySelectorAll('.stats-model-cell [tabindex], .stats-model-cell button').length,
        cells: document.querySelectorAll('.stats-model-cell').length,
      }));
      assert.ok(chrome.cells >= rowCount, `model name cells render ${label}`);
      assert.equal(chrome.buttons + chrome.focusable, 0, `a desktop name is plain text, no toggle button ${label}`);
    }
  }
  assert.deepEqual(errors, [], 'no renderer errors');
});

test('in the token usage table each head stands on the edge of its cells, and a phone keeps every name whole', async (t) => {
  const { page, errors } = await openSurface(t);
  const measure = () =>
    page.evaluate(async () => {
      const table = document.querySelector('.mx-table');
      await document.fonts.load('14px "Pretendard Variable"', table.textContent);
      await document.fonts.ready;
      const words = (cell) => {
        const range = document.createRange();
        range.selectNodeContents(cell.querySelector('.mx-table-word, .mx-table-share > span, .mx-table-sort') ?? cell);
        const { left, right } = range.getBoundingClientRect();
        return { left, right };
      };
      const [head, ...rows] = table.rows;
      return {
        heads: [...head.cells].map((cell) => ({ text: cell.textContent, kind: cell.dataset.kind, ...words(cell) })),
        rows: rows.map((row) => {
          const word = row.querySelector('.mx-table-word');
          const tag = row.querySelector('.usage-model-fast');
          return {
            cells: [...row.cells].map((cell) => ({ text: cell.textContent, ...words(cell) })),
            cut: word.scrollWidth > word.clientWidth + 1,
            title: row.cells[0].title,
            under: row.querySelector('.mx-table-sub')?.textContent,
            tagInside: tag && tag.getBoundingClientRect().right <= row.cells[0].getBoundingClientRect().right + 0.5,
          };
        }),
        overflow: Math.max(
          table.parentElement.scrollWidth - table.parentElement.clientWidth,
          document.documentElement.scrollWidth - document.documentElement.clientWidth
        ),
      };
    });
  for (const width of [375, 390, 1160]) {
    await page.setViewport({ width, height: 844 });
    await page.evaluate((mobile) => {
      document.documentElement.toggleAttribute('data-mixdog-mobile-tabs', mobile);
    }, width < 681);
    await page.evaluate(() => window.renderStats());
    await page.waitForSelector(`.mx-table${width < 681 ? '[data-phone]' : ':not([data-phone])'} tr[data-heading]`, {
      timeout: 5000,
    });
    const layout = await measure();
    const label = `at ${width}px: ${JSON.stringify(layout)}`;
    const models = layout.rows.slice(1);
    assert.ok(layout.overflow <= 1, `nothing scrolls sideways ${label}`);
    layout.heads.forEach((head, at) => {
      for (const row of layout.rows) {
        const cell = row.cells[at];
        if (!cell.text) continue;
        const side = head.kind === 'figure' ? 'right' : 'left';
        if (head.kind !== 'share')
          assert.ok(Math.abs(cell[side] - head[side]) <= 1, `${head.text} and ${cell.text} share an edge ${label}`);
      }
    });
    assert.deepEqual(
      models.map((row) => row.tagInside),
      [null, true, true],
      `the Fast marker stays inside its cell ${label}`
    );
    assert.match(models[2].title, /very.long.*Fast/i, `the title keeps the full name ${label}`);
    if (width < 681) {
      assert.deepEqual(
        layout.rows.map((row) => [row.cells.length, row.cut]),
        [
          [2, false],
          [2, false],
          [2, false],
          [2, false],
        ],
        `the name and one figure, every name whole ${label}`
      );
      assert.deepEqual(
        models.map((row) => row.under.match(/(\d+) tok\/s/)[1]),
        ['93', '148', '93'],
        `the other figures stand under the name ${label}`
      );
    } else {
      assert.equal(layout.heads.length, 10, `every column shows on a wide screen ${label}`);
      assert.deepEqual(
        models.map((row) => row.cells[3].text),
        ['93', '148', '93'],
        `speeds ${label}`
      );
    }
  }
  assert.deepEqual(errors, [], 'no renderer errors');
});

const LOCALES = new URL('./locales/', import.meta.url);
const CATALOGS = [
  ['en', {}],
  ...readdirSync(LOCALES)
    .filter((file) => file.endsWith('.json'))
    .map((file) => [file.slice(0, -5), JSON.parse(readFileSync(new URL(file, LOCALES), 'utf8'))]),
];

// Both subscription tables as drawn: per row each cell's box, its text boxes,
// its visible value and whether a mark stands before it, and how the first
// cell's words wrap.
const readTables = (page) =>
  page.evaluate(async () => {
    const tables = [...document.querySelectorAll('.quota-table, .quota-history-table')];
    await document.fonts.load('14px "Pretendard Variable"', tables.map((table) => table.textContent).join(''));
    await document.fonts.ready;
    const plain = ({ left, right, top, bottom, width }) => ({ left, right, top, bottom, width });
    const box = (node) => plain(node.getBoundingClientRect());
    // Text drawn on screen: what is clipped away for assistive technology alone is not.
    const shownTexts = (node) => {
      const texts = [];
      const walker = document.createTreeWalker(node, NodeFilter.SHOW_TEXT);
      for (let text = walker.nextNode(); text; text = walker.nextNode()) {
        if (!text.parentElement.closest('.sr-only')) texts.push(text);
      }
      return texts;
    };
    const textBoxes = (node) =>
      shownTexts(node).flatMap((text) => {
        const range = document.createRange();
        range.selectNodeContents(text);
        return [...range.getClientRects()].filter((r) => r.width > 0.5 && r.height > 0.5).map(plain);
      });
    const words = (node) => {
      const found = [];
      for (const text of shownTexts(node)) {
        for (const match of text.data.matchAll(/\S+/g)) {
          const range = document.createRange();
          range.setStart(text, match.index);
          range.setEnd(text, match.index + match[0].length);
          const parts = [...range.getClientRects()].filter((r) => r.width > 0.5);
          found.push({
            word: match[0],
            lines: new Set(parts.map((r) => Math.round(r.top))).size,
            width: parts.reduce((sum, r) => sum + r.width, 0),
          });
        }
      }
      return found;
    };
    // A cell's words, marks drawn only for the eye (aria-hidden) left out.
    const visible = (node) =>
      [...node.childNodes]
        .filter((child) => !(child instanceof Element && child.matches('.usage-figure-mark, [aria-hidden="true"]')))
        .map((child) => child.textContent.trim())
        .filter(Boolean)
        .join(' ');
    return tables.map((table) => {
      const shell = table.closest('.usage-table-shell');
      return {
        kind: table.classList.contains('quota-table') ? 'provider' : 'period',
        twoLine: table.classList.contains('usage-two-line'),
        sideways: shell.scrollWidth - shell.clientWidth,
        pager: shell.querySelector('.quota-history-pager span')?.textContent ?? null,
        headers: [...table.querySelectorAll('thead th')].map((th) => ({ text: visible(th), ...box(th) })),
        rows: [...table.querySelectorAll('tbody tr')].map((row) => {
          const first = row.cells[0];
          const firstStyle = getComputedStyle(first);
          return {
            name: first.textContent,
            plain: first.matches('.stats-model-cell:not([data-expanded])'),
            nameLines: new Set(textBoxes(first).map((r) => Math.round(r.top))).size,
            nameWidth:
              first.clientWidth -
              Number.parseFloat(firstStyle.paddingLeft) -
              Number.parseFloat(firstStyle.paddingRight),
            words: words(first),
            cells: [...row.cells].map((cell) => ({
              text: visible(cell),
              rendered: getComputedStyle(cell).display !== 'none',
              mark: cell.querySelector(':scope > .usage-figure-mark[aria-hidden="true"]')?.textContent ?? null,
              // A long model name truncates inside its cell by design.
              truncates: cell.matches('[data-expanded]'),
              ...box(cell),
              inks: textBoxes(cell),
            })),
          };
        }),
      };
    });
  });

// What assistive technology is given for a table: per body row its cells'
// accessible names, and how many column headers it can pair them with.
async function readCellNames(page, selector) {
  const tree = await page.accessibility.snapshot({ root: await page.$(selector), interestingOnly: false });
  const rows = [];
  let headers = 0;
  const walk = (node) => {
    if (node.role === 'columnheader') headers += 1;
    if (node.role === 'row') {
      const cells = (node.children ?? []).filter((child) => child.role === 'cell' || child.role === 'gridcell');
      if (cells.length) rows.push(cells.map((cell) => cell.name ?? ''));
      return;
    }
    for (const child of node.children ?? []) walk(child);
  };
  walk(tree);
  return { rows, headers };
}

const overlaps = (a, b) =>
  Math.min(a.right, b.right) - Math.max(a.left, b.left) > 1 &&
  Math.min(a.bottom, b.bottom) - Math.max(a.top, b.top) > 1;

// A two-line row: its name or range on one line with the key figure, under
// that figure's header, then every other figure on one second line, each behind
// its column's mark. Each cell names itself to assistive technology as its
// column and value, with no column headers left to mispair them. Nothing
// scrolls sideways or overlaps.
function assertTwoLineTable(table, names, label) {
  const key = table.kind === 'provider' ? table.headers.length - 1 : 1;
  const keyHeader = table.headers[key];
  assert.ok(table.twoLine, `the ${table.kind} table reads as two-line rows ${label}`);
  assert.ok(table.sideways <= 1, `the ${table.kind} table does not scroll sideways ${label}: ${table.sideways}`);
  assert.equal(names.headers, 0, `no column headers are exposed beside self-named cells ${label}`);
  assert.equal(names.rows.length, table.rows.length, `every ${table.kind} row reaches assistive technology ${label}`);
  for (const [rowIndex, row] of table.rows.entries()) {
    const where = `${table.kind} row ${row.name} ${label}`;
    const [name] = row.cells;
    const keyCell = row.cells[key];
    assert.ok(
      Math.abs(keyCell.right - keyHeader.right) <= 0.5,
      `the key figure ends under ${keyHeader.text}: ${where}: ${keyCell.right} vs ${keyHeader.right}`
    );
    assert.ok(keyCell.top < name.top + 4, `the key figure shares the first line: ${where}`);
    assert.equal(
      row.nameLines,
      1,
      `the name or range keeps to one line: ${where}: ${Math.round(name.width)}px beside ${keyCell.text} (${Math.round(keyCell.width)}px)`
    );
    const rendered = row.cells.map((cell, index) => ({ ...cell, index })).filter((cell) => cell.rendered);
    assert.deepEqual(
      names.rows[rowIndex].slice(1),
      rendered.slice(1).map((cell) => `${table.headers[cell.index].text} ${cell.text}`),
      `each figure is named by its own column, then its value: ${where}`
    );
    const shown = row.cells.filter((cell) => cell.width > 1);
    const second = row.cells.filter((cell, index) => cell.width > 1 && index !== 0 && index !== key);
    for (const cell of second) {
      assert.ok(
        cell.top >= Math.max(name.bottom, keyCell.bottom) - 0.5,
        `${cell.text} sits under the first line: ${where}`
      );
      assert.notEqual(cell.mark, null, `${cell.text} has its column's mark: ${where}`);
    }
    const tops = second.map((cell) => cell.top);
    assert.ok(
      Math.max(...tops) - Math.min(...tops) < 4,
      `the other figures keep to one second line: ${where}: ${second.map((cell) => `${cell.text} ${Math.round(cell.width)}px@${Math.round(cell.top)}`)} in ${Math.round(name.width + keyCell.width + 8)}px`
    );
    for (const [i, cell] of shown.entries()) {
      if (!cell.truncates) {
        for (const text of cell.inks) {
          assert.ok(
            text.left >= cell.left - 0.5 && text.right <= cell.right + 0.5,
            `${cell.text} stays inside its own cell: ${where}`
          );
        }
      }
      for (const other of shown.slice(i + 1)) {
        assert.ok(!overlaps(cell, other), `${cell.text} and ${other.text} do not overlap: ${where}`);
      }
    }
    if (row.plain || table.kind === 'period') {
      const split = row.words.filter((word) => word.lines > 1).map((word) => word.word);
      assert.deepEqual(split, [], `no word breaks inside itself: ${where}`);
      const widest = Math.max(...row.words.map((word) => word.width));
      assert.ok(row.nameWidth >= widest - 0.5, `the first cell is as wide as its longest word: ${where}`);
    }
  }
}

const cellNames = (page) =>
  Promise.all(['.quota-table', '.quota-history-table'].map((selector) => readCellNames(page, selector)));

test('on a phone each subscription row is exactly two lines, every figure named by its column; a split window keeps both tables as fitted columns', async (t) => {
  const quota = phoneQuotaAnswer();
  const { page, errors } = await openSurface(t);
  assert.ok(CATALOGS.length > 1, 'the catalogs are found');
  const show = async (width) => {
    await page.setViewport({ width, height: 844 });
    await page.evaluate((mobile) => {
      document.documentElement.toggleAttribute('data-mixdog-mobile-tabs', mobile);
    }, width < 681);
    await page.evaluate((value) => window.renderQuota(value), quota);
    await page.waitForFunction(
      () =>
        document.querySelectorAll('.quota-table .stats-model-row').length >= 5 &&
        document.querySelector('.quota-history-table tbody tr'),
      { timeout: 5000 }
    );
  };
  for (const [language, catalog] of CATALOGS) {
    await page.evaluate((code, strings) => window.useLanguage(code, strings), language, catalog);
    for (const width of [320, 375, 390, 430, 681, 760, 901, 960, 1000, 1100]) {
      const label = `${language} at ${width}px`;
      await show(width);
      assert.equal(
        await page.evaluate(() => document.documentElement.lang),
        language,
        `the catalog is loaded ${label}`
      );
      const tables = await readTables(page);
      const names = await cellNames(page);
      const [provider, history] = tables;
      assert.equal(provider.rows.length, 6, `the provider, its models, outside and unattributed rows ${label}`);
      assert.ok(provider.rows.filter((row) => row.plain).length === 2, `outside and unattributed rows ${label}`);
      assert.equal(history.rows.length, 2, `the forecast and New Year windows ${label}`);
      if (width < 681) {
        for (const [index, table] of tables.entries()) assertTwoLineTable(table, names[index], label);
        continue;
      }
      // A split window, and every wider one, keeps both tables as columns that
      // fit: each shown cell under its own header, nothing scrolling sideways.
      for (const table of tables) {
        assert.ok(!table.twoLine, `the ${table.kind} table keeps its columns ${label}`);
        const headers = table.headers.filter((header) => header.width > 0);
        assert.ok(
          table.sideways <= 1,
          `the ${table.kind} table does not scroll sideways ${label}: ${table.sideways}px over, columns ${headers.map((header) => `${header.text} ${Math.round(header.width)}`)}`
        );
        for (const row of table.rows) {
          const cells = row.cells.filter((cell) => cell.width > 0);
          assert.equal(cells.length, headers.length, `${row.name} has a cell per shown column ${label}`);
          for (const [index, cell] of cells.entries()) {
            assert.ok(
              Math.abs(cell.right - headers[index].right) <= 0.5,
              `${row.name} column ${headers[index].text} lines up ${label}: ${cell.right} vs ${headers[index].right}`
            );
          }
        }
      }
    }
  }
  // The pager turns to the second page and that page keeps the same layout.
  const [language, catalog] = CATALOGS.find(([code]) => code === 'de');
  await page.evaluate((code, strings) => window.useLanguage(code, strings), language, catalog);
  await show(320);
  const [, firstPage] = await readTables(page);
  assert.equal(firstPage.pager, '1 / 2');
  await page.click('.quota-history-pager button:last-of-type');
  await page.waitForFunction(
    () =>
      document.querySelector('.quota-history-pager span')?.textContent === '2 / 2' &&
      !document.querySelector('.quota-history[aria-busy="true"]'),
    { timeout: 5000 }
  );
  const [, secondPage] = await readTables(page);
  assert.notEqual(secondPage.rows[0].name, firstPage.rows[0].name, 'the second page shows its own window');
  assertTwoLineTable(secondPage, (await cellNames(page))[1], 'de at 320px, page 2');
  assert.deepEqual(errors, [], 'no renderer errors');
});

test('the open window in the history reads apart from the others on a phone and a wide window', async (t) => {
  const quota = { ...phoneQuotaAnswer(), period: { ...quotaAnswer().period, anchor: 'new-year' } };
  const { page, errors } = await openSurface(t);
  for (const width of [412, 1160]) {
    await page.setViewport({ width, height: 844 });
    await page.evaluate((mobile) => {
      document.documentElement.toggleAttribute('data-mixdog-mobile-tabs', mobile);
    }, width < 681);
    await page.evaluate((value) => window.renderQuota(value), quota);
    await page.waitForFunction(() => document.querySelectorAll('.quota-history-table tbody tr').length === 2, {
      timeout: 5000,
    });
    const looks = await page.evaluate(() =>
      [...document.querySelectorAll('.quota-history-table tbody tr')].map((row) => {
        const style = getComputedStyle(row.querySelector('.quota-history-open'));
        return {
          current: row.getAttribute('aria-current'),
          look: `${style.fontWeight} ${style.textDecorationLine} ${style.textDecorationThickness}`,
        };
      })
    );
    const label = `at ${width}px: ${JSON.stringify(looks)}`;
    assert.deepEqual(
      looks.map((row) => row.current),
      [null, 'true'],
      `only the open window is marked current ${label}`
    );
    assert.notEqual(looks[1].look, looks[0].look, `the open window looks selected ${label}`);
  }
  assert.deepEqual(errors, [], 'no renderer errors');
});

test('on a phone each request log row reads as its model and cost over the rest, inside the screen; a wide window keeps the columns', async (t) => {
  const { page, errors } = await openSurface(t);
  for (const width of [320, 375, 412, 1160]) {
    const label = `at ${width}px`;
    await page.setViewport({ width, height: 844 });
    await page.evaluate((mobile) => {
      document.documentElement.toggleAttribute('data-mixdog-mobile-tabs', mobile);
    }, width < 681);
    await page.evaluate(() => window.renderRequests());
    await page.waitForFunction(() => document.querySelectorAll('.request-log-table tbody tr').length >= 4, {
      timeout: 5000,
    });
    const layout = await page.evaluate(() => {
      const table = document.querySelector('.request-log-table');
      const shell = table.parentElement;
      const box = (node) => {
        const rect = node.getBoundingClientRect();
        return { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom, width: rect.width };
      };
      return {
        twoLine: table.classList.contains('usage-two-line'),
        sideways: shell.scrollWidth - shell.clientWidth,
        pageOverflow: document.documentElement.scrollWidth - document.documentElement.clientWidth,
        headerShown: box(table.querySelector('thead th')).width > 1,
        rows: [...table.querySelectorAll('tbody tr')].map((row) => ({
          row: box(row),
          cells: [...row.cells].map((cell) => ({ name: cell.className || 'cost', ...box(cell) })),
        })),
      };
    });
    assert.ok(layout.pageOverflow <= 0, `the page does not overflow ${label}`);
    if (width >= 681) {
      assert.ok(!layout.twoLine && layout.headerShown, `a wide window keeps the column table ${label}`);
      continue;
    }
    assert.ok(layout.sideways <= 1, `the request log does not scroll sideways ${label}: ${layout.sideways}px`);
    assert.ok(layout.twoLine && !layout.headerShown, `the phone reads each request as two lines ${label}`);
    for (const [index, { row, cells }] of layout.rows.entries()) {
      const where = `row ${index} ${label}`;
      for (const cell of cells) {
        assert.ok(cell.width > 0, `${cell.name} is shown: ${where}`);
        assert.ok(
          cell.left >= row.left - 0.5 && cell.right <= row.right + 0.5,
          `${cell.name} stays in its row: ${where}`
        );
      }
      const [time, session, model, tokens, cost, duration, status] = cells;
      const second = [time, session, tokens, duration, status];
      const firstBottom = Math.max(model.bottom, cost.bottom);
      assert.ok(cost.left >= model.right - 0.5, `the cost follows the model on its line: ${where}`);
      for (const cell of second) {
        assert.ok(cell.top >= firstBottom - 1, `${cell.name} sits under the model line: ${where}`);
      }
      // The narrowest screens may carry the last figures onto a line of their own, never over another.
      for (const [at, cell] of second.slice(1).entries()) {
        const before = second[at];
        assert.ok(
          cell.left >= before.right - 0.5 || cell.top >= before.bottom - 1,
          `${cell.name} follows ${before.name}: ${where}`
        );
      }
    }
  }
  assert.deepEqual(errors, [], 'no renderer errors');
});

// The subscription period sits at the row's end, so its calendar must open
// inward: nothing past the dialog body, nothing scrolling sideways.
test('the subscription custom calendar opens inside the dialog body on a wide window and a phone', async (t) => {
  const { page, errors } = await openSurface(t);
  for (const width of [1160, 760, 412]) {
    const label = `at ${width}px`;
    await page.setViewport({ width, height: 900 });
    await page.evaluate((mobile) => {
      document.documentElement.toggleAttribute('data-mixdog-mobile-tabs', mobile);
    }, width < 681);
    await page.evaluate((value) => window.renderQuota(value), quotaAnswer());
    await page.waitForSelector('.stats-period[data-merged] .stats-period-select .mx-select-trigger:not(:disabled)', {
      timeout: 5000,
    });
    // All has no arrows, so the dropdown, short to begin with, ends at the body's edge.
    for (const option of ['All', 'Custom']) {
      await page.click('.stats-period[data-merged] .stats-period-select .mx-select-trigger');
      await page.waitForSelector('.mx-menu [role="option"]', { timeout: 5000 });
      await page.evaluate(
        (text) =>
          [...document.querySelectorAll('.mx-menu [role="option"]')]
            .find((node) => node.textContent.trim() === text)
            .click(),
        option
      );
      await page.waitForFunction(
        () =>
          !document.querySelector('.mx-menu [role="option"]') &&
          !document.querySelector('.stats-period-select .mx-select-trigger:disabled'),
        { timeout: 5000 }
      );
    }
    await page.waitForSelector('.stats-custom-range', { timeout: 5000 });
    const layout = await page.evaluate(() => {
      const body = document.querySelector('.command-surface[data-surface="stats"] .mixdog-settings__body');
      const range = document.querySelector('.stats-custom-range').getBoundingClientRect();
      const box = body.getBoundingClientRect();
      return {
        left: range.left - box.left,
        right: box.right - range.right,
        sideways: body.scrollWidth - body.clientWidth,
      };
    });
    assert.ok(
      layout.left >= -0.5 && layout.right >= -0.5,
      `the calendar stays inside the body ${label}: ${JSON.stringify(layout)}`
    );
    assert.ok(layout.sideways <= 0, `the body does not scroll sideways ${label}: ${layout.sideways}px`);
  }
  assert.deepEqual(errors, [], 'no renderer errors');
});

test('on a phone the four summary figures stand two by two, however short they are', async (t) => {
  const { page, errors } = await openSurface(t);
  for (const width of [320, 412, 680]) {
    await page.setViewport({ width, height: 900 });
    await page.evaluate(() => document.documentElement.toggleAttribute('data-mixdog-mobile-tabs', true));
    await page.evaluate(() => window.renderStats());
    await page.waitForFunction(() => document.querySelectorAll('.stats-card > b').length === 4, { timeout: 5000 });
    const cards = await page.evaluate(() =>
      [...document.querySelectorAll('.stats-card')].map((card) => {
        const rect = card.getBoundingClientRect();
        return { left: Math.round(rect.left), top: Math.round(rect.top) };
      })
    );
    const label = `at ${width}px: ${JSON.stringify(cards)}`;
    assert.equal(cards[0].top, cards[1].top, `the first two share a row ${label}`);
    assert.equal(cards[2].top, cards[3].top, `the last two share a row ${label}`);
    assert.ok(cards[2].top > cards[0].top, `the last two sit under the first two ${label}`);
    assert.equal(cards[0].left, cards[2].left, `the columns line up ${label}`);
    assert.equal(cards[1].left, cards[3].left, `the columns line up ${label}`);
  }
  assert.deepEqual(errors, [], 'no renderer errors');
});

// Used 75% two hours into a five-hour window: 35 points over an even pace.
function pacedQuotaAnswer() {
  const answer = quotaAnswer();
  return {
    ...answer,
    focus: { ...answer.focus, usedPct: 75, peak: 75, paced: true },
    summary: { ...answer.summary, costPerPercent: 28.3 },
  };
}

test('every summary figure is a framed card, the cards share one height, and the pace note stays on one line', async (t) => {
  const { page, errors } = await openSurface(t);
  const surfaces = [
    { kind: 'token usage', render: () => window.renderStats(), notes: 0 },
    { kind: 'OAuth usage', render: (value) => window.renderQuota(value), notes: 3 },
  ];
  for (const width of [375, 1160]) {
    await page.setViewport({ width, height: 900 });
    await page.evaluate((mobile) => {
      document.documentElement.toggleAttribute('data-mixdog-mobile-tabs', mobile);
    }, width < 681);
    for (const surface of surfaces) {
      await page.evaluate(`(${surface.render})(${JSON.stringify(pacedQuotaAnswer())})`);
      await page.waitForFunction(
        (notes) =>
          document.querySelectorAll('.stats-card > b').length === 4 &&
          document.querySelectorAll('.stats-card > em').length === notes &&
          !document.querySelector('.stats-value-skeleton'),
        { timeout: 5000 },
        surface.notes
      );
      const layout = await page.evaluate(async () => {
        await document.fonts.ready;
        const framed = (node) => {
          const style = getComputedStyle(node);
          return /0px 0px 0px 1px/.test(style.boxShadow) || style.borderTopWidth === '1px';
        };
        const cards = [...document.querySelectorAll('.stats-card')].map((card) => {
          const rect = card.getBoundingClientRect();
          const note = card.querySelector('em');
          return {
            framed: framed(card),
            radius: getComputedStyle(card).borderTopLeftRadius,
            filled: getComputedStyle(card).backgroundColor !== 'rgba(0, 0, 0, 0)',
            top: Math.round(rect.top),
            height: Math.round(rect.height),
            note: note && {
              text: note.textContent,
              top: Math.round(note.getBoundingClientRect().top),
              lines: Math.round(note.getBoundingClientRect().height / parseFloat(getComputedStyle(note).lineHeight)),
              clipped: note.scrollWidth > note.clientWidth,
            },
          };
        });
        return {
          cards,
          blocks: [
            ...document.querySelectorAll(
              '.stats-surface :is(.stats-mix, .stats-trend, .usage-table-shell, .mx-table-card)'
            ),
          ].map((node) => ({ name: node.className, framed: framed(node) })),
        };
      });
      const label = `${surface.kind} at ${width}px: ${JSON.stringify(layout)}`;
      assert.ok(
        layout.cards.every((card) => card.framed && card.filled && card.radius === '10px'),
        `each figure wears the card frame ${label}`
      );
      assert.equal(new Set(layout.cards.map((card) => card.height)).size, 1, `every card is one height ${label}`);
      assert.ok(layout.blocks.length >= 3, `the mix, trend and table are present ${label}`);
      assert.ok(
        layout.blocks.every((block) => block.framed),
        `the mix, trend and table wear the card frame ${label}`
      );
      const notes = layout.cards.filter((card) => card.note).map((card) => card.note);
      for (const note of notes) {
        assert.equal(note.lines, 1, `the note "${note.text}" keeps one line ${label}`);
        assert.equal(note.clipped, false, `the note "${note.text}" fits its card ${label}`);
      }
      for (const top of new Set(layout.cards.map((card) => card.top))) {
        const row = layout.cards.filter((card) => card.top === top && card.note);
        assert.ok(
          new Set(row.map((card) => card.note.top)).size <= 1,
          `the lines under a row's figures align ${label}`
        );
      }
      if (surface.notes) {
        assert.ok(
          notes.some((note) => note.text === '35 pts over pace'),
          `the pace note reads short ${label}`
        );
      }
    }
  }
  assert.deepEqual(errors, [], 'no renderer errors');
});

test('the subscription cards hold their height while loading, so the notes arriving move nothing below', async (t) => {
  const { page, errors } = await openSurface(t);
  const measure = () =>
    page.evaluate(() => ({
      // Layout pixels, from the cards' own top: the dialog's fit scale and the
      // controls above may still settle.
      cards: [...document.querySelectorAll('.stats-card')].map((card) => card.offsetHeight),
      mixTop: document.querySelector('.quota-mix').offsetTop - document.querySelector('.stats-cards').offsetTop,
      notes: document.querySelectorAll('.stats-card > em').length,
    }));
  for (const width of [375, 1160]) {
    await page.setViewport({ width, height: 900 });
    await page.evaluate((mobile) => {
      document.documentElement.toggleAttribute('data-mixdog-mobile-tabs', mobile);
    }, width < 681);
    await page.evaluate((value) => window.renderQuota(value, true), pacedQuotaAnswer());
    await page.waitForFunction(
      () => document.querySelectorAll('.stats-card').length === 4 && document.querySelector('.quota-mix'),
      { timeout: 5000 }
    );
    const loading = await measure();
    await page.evaluate(() => window.releaseQuota());
    await page.waitForFunction(() => document.querySelectorAll('.stats-card > em').length === 3, { timeout: 5000 });
    const loaded = await measure();
    const label = `at ${width}px: ${JSON.stringify({ loading, loaded })}`;
    assert.equal(loading.notes, 0, `the notes wait for the data ${label}`);
    assert.deepEqual(loaded.cards, loading.cards, `no card grows ${label}`);
    assert.equal(loaded.mixTop, loading.mixTop, `the mix below stays put ${label}`);
  }
  assert.deepEqual(errors, [], 'no renderer errors');
});

test('each token usage provider keeps its separator; only the table card ends without one', async (t) => {
  const { page, errors } = await openSurface(t);
  await page.setViewport({ width: 1160, height: 900 });
  await page.evaluate(() => document.documentElement.toggleAttribute('data-mixdog-mobile-tabs', false));
  await page.evaluate(() => window.renderStats());
  await page.waitForSelector('.mx-table:not([data-phone]) tr[data-heading]', { timeout: 5000 });
  // A second provider group, as a period with two providers renders it.
  const edges = await page.evaluate(() => {
    const body = document.querySelector('.mx-table').tBodies[0];
    const group = [...body.rows];
    body.append(...group.map((row) => row.cloneNode(true)));
    return [group.at(-1), body.rows[body.rows.length - 1]].map(
      (row) => getComputedStyle(row.cells[0]).borderBottomWidth
    );
  });
  assert.deepEqual(
    edges,
    ['1px', '0px'],
    `the first group ends on a hairline, the last on the card frame: ${JSON.stringify(edges)}`
  );
  assert.deepEqual(errors, [], 'no renderer errors');
});
