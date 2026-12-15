import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';

const css = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const registered = (css('./font-faces.css').match(/@property[^}]*\}/g) ?? []).join('\n');
const STYLES = [
  registered,
  css('./ui/tokens.css'),
  css('./desktop/01-tokens.css'),
  // The row's flex box comes from styles.css; the app loads it first.
  css('./styles.css'),
  css('./desktop/13-tool-cards.css'),
  css('./desktop/22-markdown.css'),
].join('\n');

const TASK = 'task-toolu_01SL98suT4MEK9rL6LNT9Jhm~329';
const GREP = {
  pattern: 'account_blocked\\b|blocked_ms',
  path: 'native/core/crates',
  context: 2,
  offset: 12,
  limit: 12,
};
const COMMAND = [
  "$f = Join-Path $env:TEMP 'follow-live2.js'; Set-Content -LiteralPath $f -Encoding utf8 -Value @'",
  '(async () => { const wait=(ms)=>new Promise(r=>setTimeout(r,ms));',
  " const scroller=()=>[...document.querySelectorAll('.transcript')].find(n=>n.getClientRects().length>0);",
  ' return out; })()',
  "'@; node scripts/dom-eval.mjs --port=9825 $f",
].join('\n');
const BACKGROUND = [
  'background task',
  `task_id: ${TASK}`,
  "label: $f = Join-Path $env:TEMP 'follow-live2.js'; Set-Content -LiteralPath $f -Encoding utf8 -Value @' (async () => { const wa",
  'status: running',
  'moved to background on new user input after 0s; still running.',
].join('\n');
const OUTPUT = 'exit code: 0, duration: 5.5s\n[stdout]\n{\n "entered": 478\n}\n';
const NOTIFICATION = [
  '<task-notification>',
  `<task-id>${TASK}</task-id>`,
  '<status>completed</status>',
  '<exit-code>0</exit-code>',
  "<summary>Shell task completed (exit 0): $f = Join-Path $env:TEMP 'follow-live2.js'; Set-Content -LiteralPath $f -Encoding utf8 -Value @' (async () =&gt; { const wait=(ms)=&gt;new Promise(r=&gt;setTimeout(r,ms)…</summary>",
  `<output-file>C:/Users/sample/.mixdog/data/scratch/jobs/${TASK}.stdout.log</output-file>`,
  `<result>\n${OUTPUT}\n</result>`,
  '</task-notification>',
].join('\n');

// Each row as it was stored: a background run's completion carries no command
// (its detail is its status and id), and a search still running has no result yet.
const ROWS = [
  {
    item: {
      kind: 'tool',
      id: '01a207e9-aca6-7088-a79e-7359ff6cf355',
      name: 'shell',
      args: { type: 'result', status: 'completed', task_id: TASK, surface: 'shell' },
      result: OUTPUT,
      rawResult: NOTIFICATION,
      isError: false,
      count: 1,
      completedCount: 1,
      startedAt: 2,
      completedAt: 2,
    },
    verb: '커맨드 실행',
    detail: '완료 · NT9Jhm~329',
  },
  {
    item: { kind: 'tool', id: 'grep-running', name: 'grep', args: GREP },
    verb: '코드 검색',
    detail: `"${GREP.pattern}"`,
  },
  {
    item: {
      kind: 'tool',
      id: 'grep',
      name: 'grep',
      args: GREP,
      result: '[0 of 11 shown; offset:12 past end]',
      completedAt: 3,
    },
    verb: '코드 검색',
    detail: `"${GREP.pattern}"`,
  },
  {
    item: {
      kind: 'tool',
      id: 'shell',
      name: 'shell',
      args: { command: COMMAND, cwd: 'C:\\Work\\mixdog\\apps\\desktop', timeout_ms: 60000 },
      result: BACKGROUND,
      completedAt: 4,
    },
    verb: '커맨드 실행',
    detail: "$f = Join-Path $env:TEMP 'follow-live2.js';",
  },
];

const PAGE = `
  import React from 'react';
  import { flushSync } from 'react-dom';
  import { createRoot } from 'react-dom/client';
  import i18n from './i18n.ts';
  import ko from './locales/ko.json';
  import { ToolActivityGroup } from './transcript-tool-ui.tsx';
  const items = ${JSON.stringify(ROWS.map((row) => row.item))};
  for (const item of items) if (!item.completedAt) item.at = Date.now();
  i18n.addResourceBundle('ko', 'translation', ko, true, false);
  i18n.changeLanguage('ko').then(() => {
    const root = createRoot(document.getElementById('root'));
    window.showTools = (calls) => flushSync(() => root.render(
      React.createElement(ToolActivityGroup, { items: calls, disclosureScope: 'sess-row-layout' })
    ));
    window.showTools(items);
  });
  window.__rows = () =>
    [...document.querySelectorAll('.tool-activity-item-header')].map((header) => {
      const verb = header.querySelector('.tool-activity-item-title b');
      const detail = header.querySelector('.tool-activity-item-title small, .tool-activity-item-result');
      return {
        verb: verb.textContent,
        verbWhole: verb.scrollWidth <= verb.clientWidth,
        detail: detail ? detail.textContent : '',
        detailWidth: detail ? detail.clientWidth : 0,
        right: header.getBoundingClientRect().right,
      };
    });
`;

async function page(t) {
  const bundle = await build({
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
    stdin: { contents: PAGE, resolveDir: fileURLToPath(new URL('.', import.meta.url)), loader: 'tsx' },
    outfile: 'transcript-tool-row-layout.js',
    bundle: true,
    write: false,
    format: 'iife',
    jsx: 'automatic',
    logLevel: 'silent',
    loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' },
  });
  const script = bundle.outputFiles.find((file) => file.path.endsWith('.js')).text;
  const browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const tab = await browser.newPage();
  await tab.setViewport({ width: 900, height: 900 });
  await tab.setContent(`<!doctype html><html><head><style>
    body { margin: 0; font-family: sans-serif; }
    ${STYLES}
  </style></head><body><div id="root" style="width:720px"></div></body></html>`);
  await tab.evaluate(
    (now) => {
      Date.now = () => now;
    },
    Date.UTC(2026, 0, 1, 12)
  );
  await tab.addScriptTag({ content: script });
  await tab.waitForSelector('.tool-activity-header');
  await tab.click('.tool-activity-header');
  await tab.waitForFunction((count) => window.__rows().length === count, {}, ROWS.length);
  return tab;
}

test('every tool row keeps its verb whole and shows its detail, wide and narrow', async (t) => {
  const tab = await page(t);
  for (const width of [720, 260]) {
    await tab.evaluate((w) => {
      document.getElementById('root').style.width = `${w}px`;
    }, width);
    const rows = await tab.evaluate(() => window.__rows());
    assert.deepEqual(
      rows.map((row, index) => ({
        verb: row.verb,
        verbWhole: row.verbWhole,
        detail: row.detail.startsWith(ROWS[index].detail) && row.detailWidth > 0,
        inColumn: row.right <= width,
      })),
      ROWS.map((row) => ({ verb: row.verb, verbWhole: true, detail: true, inColumn: true })),
      `${width}px: ${JSON.stringify(rows.map((row) => row.detail))}`
    );
  }
});

test('the elapsed time updates immediately and keeps its width for two-digit seconds', async (t) => {
  const tab = await page(t);
  const ticks = await tab.evaluate(() => {
    const header = document.querySelector('.tool-activity-header');
    return [15, 16, 19, 20].map((seconds) => {
      window.showTools([
        { kind: 'tool', name: 'shell', id: 'sh', args: { command: 'npm test' }, at: Date.now() - seconds * 1000 },
      ]);
      const time = header.querySelector('.tool-working-elapsed');
      return {
        text: time.textContent,
        motion: time.getAnimations({ subtree: true }).length,
        width: time.getBoundingClientRect().width,
      };
    });
  });
  assert.deepEqual(
    ticks.map((tick) => tick.text),
    ['15초', '16초', '19초', '20초']
  );
  assert.deepEqual(
    ticks.map((tick) => tick.motion),
    [0, 0, 0, 0]
  );
  assert.equal(new Set(ticks.map((tick) => tick.width)).size, 1);
});

test('the summary eases new tools and rolls just the counts, including a second edit', async (t) => {
  const tab = await page(t);
  const result = await tab.evaluate(() => {
    const header = document.querySelector('.tool-activity-header');
    const arrow = () => header.querySelector('.tool-chevron').getBoundingClientRect().left;
    const number = () => {
      const box = header.querySelector('.tool-activity-title .tool-number');
      const text = document.createRange();
      text.selectNodeContents(box.lastElementChild);
      return { width: text.getBoundingClientRect().width, reserved: box.getBoundingClientRect().width };
    };
    const animations = () => header.getAnimations({ subtree: true });
    const finish = () => {
      for (const animation of animations()) animation.finish();
    };
    const read = (count) => ({ kind: 'tool', name: 'read', id: 'r', count, result: 'ok', completedAt: 1 });
    const edit = (id) => ({
      kind: 'tool',
      name: 'edit',
      id,
      result: 'ok',
      completedAt: 1,
      args: { file_path: id, old_string: 'a', new_string: 'b' },
      uiDiff: `diff --git a/${id} b/${id}\n--- a/${id}\n+++ b/${id}\n@@ -1 +1 @@\n-a\n+b`,
    });
    window.showTools([read(9)]);
    finish();
    const start = arrow();
    const single = number();
    window.showTools([read(10)]);
    finish();
    const ten = arrow();
    const double = number();
    window.showTools([read(10), edit('a.ts')]);
    for (const a of animations()) {
      a.pause();
      a.currentTime = a.effect.getTiming().duration / 4;
    }
    const between = arrow();
    finish();
    const end = arrow();
    window.showTools([read(10), edit('a.ts'), edit('b.ts')]);
    const moving = (selector) => header.querySelector(selector).getAnimations({ subtree: true }).length > 0;
    const result = {
      start,
      ten,
      between,
      end,
      single,
      double,
      label: header.querySelector('.tool-activity-title').textContent,
      lines: header.querySelector('.tool-diff-counts').textContent,
      rolls: ['.tool-activity-title', '.tool-diff-counts i', '.tool-diff-counts em'].map(moving),
    };
    window.showTools([
      { ...edit('new.ts'), uiDiff: `diff --git a/new.ts b/new.ts\n@@ -0,0 +1,50 @@\n${'+a\n'.repeat(50)}` },
    ]);
    finish();
    const halves = [...header.querySelectorAll('.tool-diff-counts > *')].map((half) => {
      const text = document.createRange();
      text.selectNodeContents(half);
      const style = getComputedStyle(half);
      const width = half.getBoundingClientRect().width - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
      return { label: half.textContent, width, text: text.getBoundingClientRect().width };
    });
    return { ...result, halves };
  });
  assert.equal(result.single.reserved, result.single.width, 'one digit takes only its own width');
  assert.equal(result.double.reserved, result.double.width, 'two digits fit without clipping');
  assert.equal(
    result.ten - result.start,
    result.double.width - result.single.width,
    '9 → 10 moves the chevron by the added digit'
  );
  assert.ok(result.ten < result.between && result.between < result.end, JSON.stringify(result));
  assert.equal(result.label, '파일 10개 읽기, 파일 2개 편집');
  assert.equal(result.lines, '+2−2');
  assert.deepEqual(result.rolls, [true, true, true]);
  assert.deepEqual(
    result.halves.map((half) => half.label),
    ['+50', '−0']
  );
  for (const half of result.halves) assert.equal(half.width, half.text, `${half.label} takes only its content width`);
});
