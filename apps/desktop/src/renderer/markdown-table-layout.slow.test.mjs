import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';
import { launchPuppeteerBrowser } from '../../../../src/runtime/shared/browser-launch.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

let stylesBuild;
async function openTablePage(t) {
  stylesBuild ??= build({
    stdin: {
      resolveDir: fileURLToPath(new URL('.', import.meta.url)),
      loader: 'css',
      contents:
        '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css";',
    },
    outfile: 'markdown-table.css',
    bundle: true,
    write: false,
    loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' },
  });
  const styles = await stylesBuild;
  const page = await freshPage(t, {
    // The app's scrollbars take room; puppeteer hides them by default.
    launch: (options) => launchPuppeteerBrowser(puppeteer, { ...options, ignoreDefaultArgs: ['--hide-scrollbars'] }),
  });
  return { page, css: styles.outputFiles[0].text };
}

const HARNESS = `
  import { flushSync } from 'react-dom';
  import { createRoot } from 'react-dom/client';
  import { parseMarkdownToHast } from './markdown-ast';
  import MarkdownAstBody from './MarkdownAstBody';
  import MarkdownBody from './MarkdownBody';
  import { preloadSyncMarkdownParser } from './markdown-worker-client';

  const copyControl = () => null;
  let root = null;
  const frames = () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  // A reply's blocks; called again, the same tree takes the longer text as a stream does.
  window.renderMarkdown = (text) => {
    root ??= createRoot(document.getElementById('body'));
    flushSync(() => root.render(<MarkdownAstBody root={parseMarkdownToHast(text)} copyControl={copyControl} />));
    return frames();
  };
  // The body every other surface mounts (agent cards, side questions, dialogs).
  window.renderBody = async (text) => {
    await preloadSyncMarkdownParser();
    root ??= createRoot(document.getElementById('body'));
    flushSync(() => root.render(<MarkdownBody text={text} copyControl={copyControl} />));
    return frames();
  };
`;

/** The surfaces a test mounts Markdown in; each mount point is #body. */
const SURFACES = {
  reply: { html: '<div class="message-body markdown" id="body"></div>', render: 'renderMarkdown' },
  taskAnswer: {
    html: '<section class="mx-task-card"><div class="mx-task-card-answer" id="body"></div></section>',
    render: 'renderBody',
  },
  // The same card holding the parsed blocks themselves, with nothing between them and the card.
  taskAnswerBlocks: {
    html: '<section class="mx-task-card"><div class="mx-task-card-answer" id="body"></div></section>',
    render: 'renderMarkdown',
  },
};

/** A page that renders Markdown through the app's own components into a
 *  transcript column `width` px wide with a 24px inset on each side, inside a
 *  600px vertical scroller (#viewport) standing in for the transcript. */
let harnessBuild;
async function openMarkdownPage(t) {
  const { page, css } = await openTablePage(t);
  harnessBuild ??= build({
    stdin: { resolveDir: fileURLToPath(new URL('.', import.meta.url)), loader: 'tsx', contents: HARNESS },
    outfile: 'markdown-table-harness.js',
    bundle: true,
    write: false,
    format: 'iife',
    jsx: 'automatic',
    logLevel: 'error',
    define: { 'process.env.NODE_ENV': '"production"' },
    loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' },
    plugins: [
      {
        name: 'markdown-only-lazy-imports',
        setup(builder) {
          builder.onResolve({ filter: /.*/ }, (args) =>
            args.kind === 'dynamic-import' && !/^\.\/markdown-ast$/.test(args.path)
              ? { path: args.path, external: true }
              : null
          );
        },
      },
    ],
  });
  const bundle = await harnessBuild;
  const script = bundle.outputFiles.find((file) => file.path.endsWith('.js')).text;
  const styles = [css, ...bundle.outputFiles.filter((file) => file.path.endsWith('.css')).map((file) => file.text)];
  const render = async (width, markdown, { phone = false, surface = 'reply' } = {}) => {
    await page.setViewport({ width, height: 800, hasTouch: phone });
    await page.setContent(`<!doctype html><html${phone ? ' data-mixdog-mobile-tabs' : ''}><body>
      <main class="workspace" style="width:${width}px;height:800px">
        <section class="conversation" style="height:800px">
          <div id="viewport" style="height:600px;overflow-y:auto;scrollbar-width:none">
            <div style="padding:0 24px">${SURFACES[surface].html}</div>
            <div style="height:1200px"></div>
          </div>
        </section></main></body></html>`);
    await page.addStyleTag({ content: styles.join('\n') });
    await page.addScriptTag({ content: script });
    await page.evaluate((name, text) => window[name](text), SURFACES[surface].render, markdown);
  };
  // The same tree takes a longer text, as a streamed reply does.
  const update = (markdown) => page.evaluate((text) => window.renderMarkdown(text), markdown);
  return { page, render, update };
}

const waitForScroll = (page, selector, axis) =>
  page.waitForFunction((selector, axis) => document.querySelector(selector)[axis] > 0, {}, selector, axis);

const centreOf = (page, selector) =>
  page.$eval(selector, (element) => {
    const rect = element.getBoundingClientRect();
    return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2, left: rect.left, bottom: rect.bottom };
  });

const tableGeometry = (page) =>
  page.evaluate(() => {
    const body = document.getElementById('body').getBoundingClientRect();
    const frame = document.querySelector('.markdown-table-frame').getBoundingClientRect();
    const scroller = document.querySelector('.markdown-table');
    return {
      body: [body.left, body.right],
      frame: [frame.left, frame.right],
      table: scroller.querySelector('table').getBoundingClientRect().width,
      scrollWidth: scroller.scrollWidth,
      clientWidth: scroller.clientWidth,
      scrollLeft: scroller.scrollLeft,
    };
  });

test('a few-column table with a long token scrolls sideways inside its frame on a phone', async (t) => {
  const { page, render } = await openMarkdownPage(t);
  const token = 'MIXDOG_DESKTOP_RENDERER_MARKDOWN_TABLE_OVERFLOW_GUARD';
  const markdown = `| Setting | Value | Note |\n| --- | --- | --- |\n| key | ${token} | 긴 식별자 |\n| mode | on | 기본값 |`;
  for (const width of [360, 412]) {
    await render(width, markdown, { phone: true });
    const geometry = await tableGeometry(page);
    const label = `${width}px: ${JSON.stringify(geometry)}`;
    assert.ok(geometry.frame[0] >= geometry.body[0] - 0.5 && geometry.frame[1] <= geometry.body[1] + 0.5, label);
    assert.ok(geometry.table > geometry.frame[1] - geometry.frame[0], `the token outgrows the frame: ${label}`);
    // The token stays whole: the table scrolls rather than cutting it.
    const tokenLines = await page.evaluate((text) => {
      const cell = [...document.querySelectorAll('td')].find((td) => td.textContent === text);
      const range = document.createRange();
      range.selectNodeContents(cell);
      return new Set([...range.getClientRects()].map((rect) => Math.round(rect.top))).size;
    }, token);
    assert.equal(tokenLines, 1, label);

    const box = await centreOf(page, '.markdown-table');
    // Wheel and key scrolls animate: the table rests before it goes back.
    const rewind = () =>
      page.evaluate(async () => {
        const scroller = document.querySelector('.markdown-table');
        const frame = () => new Promise((resolve) => requestAnimationFrame(resolve));
        for (let still = 0, last = -1; still < 5; await frame()) {
          still = scroller.scrollLeft === last ? still + 1 : 0;
          last = scroller.scrollLeft;
        }
        scroller.scrollLeft = 0;
      });
    await page.touchscreen.touchStart(box.x, box.y);
    for (let step = 1; step <= 6; step += 1) await page.touchscreen.touchMove(box.x - step * 20, box.y);
    await page.touchscreen.touchEnd();
    await waitForScroll(page, '.markdown-table', 'scrollLeft');
    const swiped = await tableGeometry(page);
    assert.ok(swiped.scrollLeft > 0, `${width}px: a sideways swipe scrolls the table: ${JSON.stringify(swiped)}`);

    await rewind();
    await page.mouse.move(box.x, box.y);
    await page.mouse.wheel({ deltaX: 120 });
    await waitForScroll(page, '.markdown-table', 'scrollLeft');
    assert.ok((await tableGeometry(page)).scrollLeft > 0, `${width}px: a sideways trackpad scroll moves the table`);

    await rewind();
    await page.focus('.markdown-table');
    await page.keyboard.press('ArrowRight');
    // The key's scroll animates.
    await waitForScroll(page, '.markdown-table', 'scrollLeft');
    const keyed = await page.evaluate(() => {
      const scroller = document.querySelector('.markdown-table');
      return { scrollLeft: scroller.scrollLeft, focused: document.activeElement === scroller };
    });
    assert.ok(keyed.scrollLeft > 0, `${width}px: the arrow key scrolls the focused table: ${JSON.stringify(keyed)}`);

    // An upward swipe that starts on the table scrolls the transcript, not the table.
    // On a page rendered anew: a scroll position written by script onto a table the compositor last scrolled by touch
    // makes Chrome latch the next touch scroll onto the table, which a script never does in the app.
    await render(width, markdown, { phone: true });
    const fresh = await centreOf(page, '.markdown-table');
    await page.touchscreen.touchStart(fresh.x, fresh.y + 20);
    for (let step = 1; step <= 6; step += 1) await page.touchscreen.touchMove(fresh.x, fresh.y + 20 - step * 20);
    await page.touchscreen.touchEnd();
    // The swipe's scroll lands on the compositor's time, not after a number of frames: a swipe that never lands fails below.
    await page
      .waitForFunction(() => document.getElementById('viewport').scrollTop > 0, { timeout: 10_000 })
      .catch(() => {});
    const vertical = await page.evaluate(() => ({
      transcript: document.getElementById('viewport').scrollTop,
      table: document.querySelector('.markdown-table').scrollLeft,
    }));
    assert.ok(vertical.transcript > 0 && vertical.table === 0, `${width}px: ${JSON.stringify(vertical)}`);
  }
});
