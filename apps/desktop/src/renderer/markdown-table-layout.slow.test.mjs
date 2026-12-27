import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { inflateSync } from 'node:zlib';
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

// Reads one pixel of a 1x1 8-bit RGB/RGBA PNG.
function pixelOf(png) {
  const colorType = png[25];
  const channels = colorType === 6 ? 4 : 3;
  const idat = [];
  for (let at = 8; at < png.length; ) {
    const length = png.readUInt32BE(at);
    if (png.toString('latin1', at + 4, at + 8) === 'IDAT') idat.push(png.subarray(at + 8, at + 8 + length));
    at += 12 + length;
  }
  const raw = inflateSync(Buffer.concat(idat));
  return Array.from(raw.subarray(1, 1 + channels)).slice(0, 3);
}

// The frame's hairline ring is painted OUTSIDE its box. The last block of a
// reply has no bottom margin, so the transcript row (overflow: clip) ends at the
// frame's bottom edge and used to clip the ring's bottom line.
test('the markdown table card keeps its bottom hairline inside a transcript row', async (t) => {
  const { page, css } = await openTablePage(t);
  const rows = ['작업', '검토', '수정', '테스트', '배포'].map((name) => `<tr><td>${name}</td><td>완료</td></tr>`);
  for (const width of [900, 375]) {
    await page.setViewport({ width, height: 600, deviceScaleFactor: 1 });
    await page.setContent(`<!doctype html><html data-mixdog-theme="dark"><body>
      <main class="workspace" style="width:${width}px;height:600px"><section class="conversation" style="height:600px">
        <div class="transcript-virtual-space" style="height:400px"><div class="transcript-virtual-row">
          <div class="transcript-virtual-row-content" data-tag="AssistantPart" style="padding-left:24px;padding-right:24px">
            <div class="message assistant"><div class="message-body markdown">
              <p>표</p>
              <div class="markdown-table-frame"><div class="markdown-table" tabindex="0"><table>
                <thead><tr><th>작업</th><th>상태</th></tr></thead><tbody>${rows.join('')}</tbody>
              </table></div></div>
            </div></div>
          </div>
        </div></div>
      </section></main></body></html>`);
    await page.addStyleTag({ content: css });
    const geometry = await page.evaluate(() => {
      const frame = document.querySelector('.markdown-table-frame').getBoundingClientRect();
      const row = document.querySelector('.transcript-virtual-row').getBoundingClientRect();
      return { left: frame.left, right: frame.right, top: frame.top, bottom: frame.bottom, rowBottom: row.bottom };
    });
    const pixelAt = async (x, y) =>
      pixelOf(
        await page.screenshot({ clip: { x: Math.floor(x), y: Math.floor(y), width: 1, height: 1 }, type: 'png' })
      );
    const midX = (geometry.left + geometry.right) / 2;
    const sideRing = await pixelAt(geometry.left - 1, (geometry.top + geometry.bottom) / 2);
    const bottomRing = await pixelAt(midX, geometry.bottom);
    const sheet = await pixelAt(geometry.left - 8, (geometry.top + geometry.bottom) / 2);
    assert.notDeepEqual(sideRing, sheet, `${width}px: the side ring is visible against the sheet`);
    assert.ok(
      geometry.rowBottom >= geometry.bottom + 1,
      `${width}px: the row covers the ring: ${JSON.stringify(geometry)}`
    );
    assert.deepEqual(bottomRing, sideRing, `${width}px: bottom ring ${bottomRing} matches side ring ${sideRing}`);
  }
});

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

const settle = (page) =>
  page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));

const waitForScroll = (page, selector, axis) =>
  page.waitForFunction((selector, axis) => document.querySelector(selector)[axis] > 0, {}, selector, axis);

const centreOf = (page, selector) =>
  page.$eval(selector, (element) => {
    const rect = element.getBoundingClientRect();
    return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2, left: rect.left, bottom: rect.bottom };
  });

/** Lines the caption of the first element matching `selector` takes, whatever box the element is. */
const textLines = (page, selector) =>
  page.$eval(selector, (element) => {
    const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
    const tops = new Set();
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      if (node.parentElement.closest('.seti-icon')) continue;
      const range = document.createRange();
      range.selectNodeContents(node);
      for (const rect of range.getClientRects()) if (rect.width > 0) tops.add(Math.round(rect.top));
    }
    return tops.size;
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

const WIDE_TABLE =
  '| Setting | Value | Note |\n| --- | --- | --- |\n| key | MIXDOG_DESKTOP_RENDERER_MARKDOWN_TABLE_HORIZONTAL_OVERFLOW_REGRESSION_GUARD_VALUE | identifier |\n| mode | on | default |';

/** How far the last row's cell content reaches below what the table shows
 *  (positive: hidden under the bar or the scroller's edge). */
const lastRowHidden = (page) =>
  page.evaluate(() => {
    const scroller = document.querySelector('.markdown-table');
    const visibleBottom = scroller.getBoundingClientRect().top + scroller.clientTop + scroller.clientHeight;
    let contentBottom = 0;
    for (const cell of document.querySelectorAll('tbody tr:last-child td')) {
      const style = getComputedStyle(cell);
      contentBottom = Math.max(
        contentBottom,
        cell.getBoundingClientRect().bottom - parseFloat(style.paddingBottom) - parseFloat(style.borderBottomWidth)
      );
    }
    return contentBottom - visibleBottom;
  });

test('a desktop table shows all of its last row above the bar, at any pane width', async (t) => {
  const { page, render } = await openMarkdownPage(t);
  for (const width of [360, 520, 700]) {
    await render(width, WIDE_TABLE);
    const state = await page.evaluate(() => {
      const scroller = document.querySelector('.markdown-table');
      return {
        overflowing: scroller.hasAttribute('data-overflowing'),
        bar: scroller.offsetHeight - scroller.clientHeight,
      };
    });
    assert.ok(state.overflowing && state.bar > 0, `${width}px: ${JSON.stringify(state)}`);
    const hidden = await lastRowHidden(page);
    assert.ok(hidden <= 0.5, `${width}px: the last row reaches ${hidden}px under the bar`);
  }
});

test('a mouse reaches the hidden columns of a desktop table through its bar, and the bar adds no height', async (t) => {
  const { page, render } = await openMarkdownPage(t);
  await render(700, WIDE_TABLE);
  const heights = await page.evaluate(() => ({
    frame: document.querySelector('.markdown-table-frame').getBoundingClientRect().height,
    table: document.querySelector('.markdown-table table').getBoundingClientRect().height,
  }));
  assert.ok(Math.abs(heights.frame - heights.table) <= 0.5, JSON.stringify(heights));
  assert.ok((await lastRowHidden(page)) <= 0.5, 'the last row shows above the bar');

  // The plain vertical wheel over the table scrolls the transcript.
  const box = await centreOf(page, '.markdown-table');
  await page.mouse.move(box.x, box.y);
  await page.mouse.wheel({ deltaY: 200 });
  await waitForScroll(page, '#viewport', 'scrollTop');
  await settle(page);
  const wheeled = await page.evaluate(() => ({
    transcript: document.getElementById('viewport').scrollTop,
    table: document.querySelector('.markdown-table').scrollLeft,
  }));
  assert.ok(wheeled.transcript > 0 && wheeled.table === 0, JSON.stringify(wheeled));
  await page.evaluate(() => {
    document.getElementById('viewport').scrollTop = 0;
  });
  await settle(page);

  // The bar's thumb starts at the left end of the table's bottom edge.
  const bar = await centreOf(page, '.markdown-table');
  await page.mouse.move(bar.left + 12, bar.bottom - 4);
  await page.mouse.down();
  await page.mouse.move(bar.left + 160, bar.bottom - 4, { steps: 8 });
  await page.mouse.up();
  await waitForScroll(page, '.markdown-table', 'scrollLeft');
  assert.ok((await tableGeometry(page)).scrollLeft > 0, 'dragging the bar scrolls the table');
});

test('a streamed table that starts to overflow keeps its height', async (t) => {
  const { page, render, update } = await openMarkdownPage(t);
  const token = 'MIXDOG_DESKTOP_RENDERER_MARKDOWN_TABLE_HORIZONTAL_OVERFLOW_REGRESSION_GUARD_VALUE';
  const reply = (length) =>
    `| Setting | Value | Note |\n| --- | --- | --- |\n| key | ${token.slice(0, length)} | identifier |\n\nAfter the table.`;
  // Desktop at a width whose cells' bottom padding holds the whole bar; the phone shows no bar.
  for (const [phone, width] of [
    [false, 520],
    [true, 412],
  ]) {
    await render(width, reply(10), { phone });
    let previous = null;
    let crossed = false;
    for (let length = 11; length <= token.length; length += 1) {
      await update(reply(length));
      const step = await page.evaluate(() => {
        const scroller = document.querySelector('.markdown-table');
        return {
          overflowing: scroller.hasAttribute('data-overflowing'),
          frame: document.querySelector('.markdown-table-frame').getBoundingClientRect().height,
          after: [...document.querySelectorAll('#body p')].at(-1).getBoundingClientRect().top,
        };
      });
      if (step.overflowing && previous && !previous.overflowing) {
        crossed = true;
        const label = `${phone ? 'phone' : 'desktop'}: ${JSON.stringify({ previous, step })}`;
        assert.equal(step.frame, previous.frame, label);
        assert.equal(step.after, previous.after, label);
      }
      previous = step;
    }
    assert.ok(crossed, `${phone ? 'phone' : 'desktop'}: the table crossed into overflow`);
  }
});

test('an agent task answer wraps a long heading inside its card', async (t) => {
  const { page, render } = await openMarkdownPage(t);
  await render(
    360,
    '## See https://github.com/mixdog-app/mixdog/blob/main/apps/desktop/src/renderer/desktop/22-markdown.css#L449-L465\n\nThe answer.',
    { surface: 'taskAnswer' }
  );
  const geometry = await page.evaluate(() => {
    const heading = document.querySelector('h2');
    return {
      scrollWidth: heading.scrollWidth,
      clientWidth: heading.clientWidth,
      right: heading.getBoundingClientRect().right,
      cardRight: document.getElementById('body').getBoundingClientRect().right,
    };
  });
  assert.ok(geometry.scrollWidth <= geometry.clientWidth, JSON.stringify(geometry));
  assert.ok(geometry.right <= geometry.cardRight + 0.5, JSON.stringify(geometry));
});

test('a task card answer that fits keeps the look of its own blocks', async (t) => {
  const { page, render } = await openMarkdownPage(t);
  const answer = '## Summary\n\n| Item | State |\n| --- | --- |\n| build | done |';
  const measure = () =>
    page.evaluate(() => {
      const heading = document.querySelector('h2');
      return {
        headingHeight: heading.getBoundingClientRect().height,
        headingFont: getComputedStyle(heading).fontSize,
        table: document.querySelector('.markdown-table-frame').getBoundingClientRect().height,
      };
    });
  await render(412, answer, { surface: 'taskAnswerBlocks' });
  const blocks = await measure();
  await render(412, answer, { surface: 'taskAnswer' });
  assert.deepEqual(await measure(), blocks);
});

const linkLines = (page) =>
  page.evaluate(() =>
    [...document.querySelectorAll('.markdown a')].map((link) => {
      const rects = [...link.getClientRects()];
      const next = link.nextSibling;
      let afterOnSameLine = null;
      if (next?.nodeType === Node.TEXT_NODE && next.length > 0) {
        const range = document.createRange();
        range.setStart(next, 0);
        range.setEnd(next, 1);
        afterOnSameLine = Math.abs(range.getBoundingClientRect().top - rects.at(-1).top) < 1;
      }
      return {
        lines: new Set(rects.map((rect) => Math.round(rect.top))).size,
        afterOnSameLine,
        right: Math.max(...rects.map((rect) => rect.right)),
        lineRight: document.getElementById('body').getBoundingClientRect().right,
      };
    })
  );

test('a file link that fits stays one unbroken run, in a table and before the words that follow it', async (t) => {
  const { page, render } = await openMarkdownPage(t);
  const table =
    '| File | Note |\n| --- | --- |\n| [src/renderer/tab-strip-fades.ts](src/renderer/tab-strip-fades.ts) | 스트립 가장자리 페이드는 스크롤 위치에 따라 켜지고, the strip keeps its selected tab in view while tabs change |';
  for (const width of [412, 700, 900]) {
    await render(width, table);
    const [link] = await linkLines(page);
    assert.equal(link.lines, 1, `${width}px: ${JSON.stringify(link)}`);
  }
  const prose =
    '탭 스트립의 가장자리는 [src/tab-strip.ts](src/tab-strip.ts)입니다. 자세한 내용은 [src/renderer/tab-strip-fades.ts](src/renderer/tab-strip-fades.ts).';
  for (const width of [260, 270, 284]) {
    await render(width, prose);
    for (const link of await linkLines(page)) {
      assert.equal(link.lines, 1, `${width}px: ${JSON.stringify(link)}`);
      assert.equal(link.afterOnSameLine, true, `${width}px: the text after the link stays with it`);
    }
  }
});

test('a file link wider than its line wraps inside the column', async (t) => {
  const { page, render } = await openMarkdownPage(t);
  const path = 'apps/desktop/src/renderer/transcript_virtual_row_measure_contract_integration.slow.test.mjs';
  await render(360, `Open [${path}](${path}) next.`);
  const [link] = await linkLines(page);
  assert.ok(link.lines > 1 && link.right <= link.lineRight + 0.5, JSON.stringify(link));
});

test('a file link whose caption grows in place is fitted again', async (t) => {
  const { page, render, update } = await openMarkdownPage(t);
  const path = 'apps/desktop/src/renderer/transcript_virtual_row_measure_contract_integration.slow.test.mjs';
  // Alone in its paragraph, so the longer caption leaves the paragraph's size unchanged.
  await render(360, '[src/a.ts](src/a.ts)');
  await update(`[${path}](${path})`);
  await settle(page);
  const [link] = await linkLines(page);
  assert.ok(link.lines > 1 && link.right <= link.lineRight + 0.5, JSON.stringify(link));
});

test('a file link that grows beside another link of its paragraph is fitted again', async (t) => {
  const { page, render, update } = await openMarkdownPage(t);
  const path = 'apps/desktop/src/renderer/transcript_virtual_row_measure_contract_integration.slow.test.mjs';
  await render(360, '[src/a.ts](src/a.ts)  \n[src/b.ts](src/b.ts)');
  await update(`[src/a.ts](src/a.ts)  \n[${path}](${path})`);
  await settle(page);
  const [, grown] = await linkLines(page);
  assert.ok(grown.lines > 1 && grown.right <= grown.lineRight + 0.5, JSON.stringify(grown));
});

test('a file mention in a few-column table stays whole and the table scrolls inside its frame at phone width', async (t) => {
  const { page, render } = await openMarkdownPage(t);
  const markdown =
    '| File | Status | 담당 |\n| --- | --- | --- |\n| src/renderer/transcript_virtual_row_measure_contract.ts | new | 렌더러 |';
  for (const width of [360, 412]) {
    await render(width, markdown);
    const lines = await page.$eval('td .markdown-path-mention', (mention) => mention.getClientRects().length);
    assert.equal(lines, 1, `${width}px: the path is not cut into pieces`);
    const geometry = await tableGeometry(page);
    assert.ok(geometry.frame[1] <= geometry.body[1] + 0.5, `${width}px: ${JSON.stringify(geometry)}`);
    assert.ok(geometry.scrollWidth > geometry.clientWidth, `${width}px: ${JSON.stringify(geometry)}`);
  }
});

test('on a phone a file path beside columns of long words keeps readable pieces and the table scrolls', async (t) => {
  const { page, render } = await openMarkdownPage(t);
  const path = 'src/renderer/transcript_virtual_row_measure_contract.ts';
  const markdown = `| File | Status | Owner | Notes |\n| --- | --- | --- | --- |\n| ${path} | implemented | infrastructure | acknowledgement |`;
  for (const width of [360, 412]) {
    await render(width, markdown, { phone: true });
    const lines = await textLines(page, 'td .markdown-path-mention');
    assert.ok(lines <= Math.ceil(path.length / 8), `${width}px: the path is cut into ${lines} lines`);
    const geometry = await tableGeometry(page);
    assert.ok(geometry.frame[1] <= geometry.body[1] + 0.5, `${width}px: ${JSON.stringify(geometry)}`);
    assert.ok(geometry.scrollWidth > geometry.clientWidth, `${width}px: ${JSON.stringify(geometry)}`);
  }
});

test('on a phone a table of short file links fits the column with every name whole', async (t) => {
  const { page, render } = await openMarkdownPage(t);
  await render(360, '| A | B | C |\n| --- | --- | --- |\n| [a.ts](a.ts) | [b.ts](b.ts) | [c.ts](c.ts) |', {
    phone: true,
  });
  const names = [];
  for (const column of [1, 2, 3]) {
    const selector = `td:nth-child(${column}) .markdown-path-link`;
    // The caption follows the file icon's glyph.
    const name = await page.$eval(selector, (link) => link.textContent.trim().slice(-4));
    names.push({ name, lines: await textLines(page, selector) });
  }
  assert.deepEqual(
    names,
    ['a.ts', 'b.ts', 'c.ts'].map((name) => ({ name, lines: 1 }))
  );
  const geometry = await tableGeometry(page);
  assert.ok(geometry.scrollWidth <= geometry.clientWidth, JSON.stringify(geometry));
  assert.ok(geometry.frame[1] <= geometry.body[1] + 0.5, JSON.stringify(geometry));
});

test('a heading with a long URL wraps inside the column', async (t) => {
  const { page, render } = await openMarkdownPage(t);
  await render(
    360,
    '## See https://github.com/mixdog-app/mixdog/blob/main/apps/desktop/src/renderer/desktop/22-markdown.css#L449-L465'
  );
  const geometry = await page.evaluate(() => {
    const heading = document.querySelector('h2');
    return {
      scrollWidth: heading.scrollWidth,
      clientWidth: heading.clientWidth,
      right: heading.getBoundingClientRect().right,
      bodyRight: document.getElementById('body').getBoundingClientRect().right,
    };
  });
  assert.ok(geometry.scrollWidth <= geometry.clientWidth, JSON.stringify(geometry));
  assert.ok(geometry.right <= geometry.bodyRight + 0.5, JSON.stringify(geometry));
});

test('a many-column markdown table fits a narrow pane without scrolling sideways', async (t) => {
  const { page, css } = await openTablePage(t);
  const columns = Array.from({ length: 12 }, (_, index) => index);
  const row = (tag, text) => `<tr>${columns.map((n) => `<${tag}>${text}${n}</${tag}>`).join('')}</tr>`;
  for (const width of [375, 600]) {
    await page.setViewport({ width, height: 800 });
    await page.setContent(`<!doctype html><html><body>
      <main class="workspace" style="width:${width}px"><section class="conversation"><div class="message-body markdown">
        <div class="markdown-table-frame"><div class="markdown-table" tabindex="0"><table data-wide>
          <thead>${row('th', 'Heading')}</thead><tbody>${row('td', 'value')}${row('td', 'https://example.com/a/very/long/token')}</tbody>
        </table></div></div>
      </div></section></main></body></html>`);
    await page.addStyleTag({ content: css });
    const sizes = await page.evaluate(() => {
      const table = document.querySelector('.markdown-table');
      return { scrollWidth: table.scrollWidth, clientWidth: table.clientWidth };
    });
    assert.ok(sizes.clientWidth > 0);
    assert.ok(sizes.scrollWidth <= sizes.clientWidth, `${width}px: ${JSON.stringify(sizes)}`);
  }
});

test('CJK table cells wrap inside the frame', async (t) => {
  const { page, css } = await openTablePage(t);
  const cjk = [
    ['한국어', '지표 분석 계속 보기', '짧은 광고를 보면 지표 분석을 계속 볼 수 있어요'],
    ['일본어', '指標分析を続けて見る', '短い広告を見ると指標分析を引き続き利用できます'],
    ['중국어', '继续查看指标分析', '观看一段短广告即可继续查看指标分析观看一段短广告即可继续查看指标分析'],
  ];
  const cell = (text) => `<td${/[\u3040-\u30ff\u4e00-\u9fff]/.test(text) ? ' data-cjk' : ''}>${text}</td>`;
  await page.setViewport({ width: 420, height: 800 });
  await page.setContent(`<!doctype html><html><body>
    <main class="workspace" style="width:420px"><section class="conversation"><div class="message-body markdown">
      <div class="markdown-table-frame"><div class="markdown-table" tabindex="0"><table>
        <thead><tr><th>언어</th><th>제목</th><th>설명</th></tr></thead>
        <tbody>${cjk.map((cells) => `<tr>${cells.map(cell).join('')}</tr>`).join('')}</tbody>
      </table></div></div>
    </div></section></main></body></html>`);
  await page.addStyleTag({ content: css });
  const cjkSizes = await page.evaluate(() => ({
    frame: document.querySelector('.markdown-table-frame').getBoundingClientRect().width,
    table: document.querySelector('.markdown-table table').getBoundingClientRect().width,
  }));
  assert.ok(cjkSizes.table <= cjkSizes.frame + 0.5, `CJK table: ${JSON.stringify(cjkSizes)}`);
});
