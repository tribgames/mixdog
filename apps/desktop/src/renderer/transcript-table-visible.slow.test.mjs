// Set MIXDOG_TABLE_CAPTURES to a folder to keep screenshots of the table
// scrolled in from the parking reach's edge, and of any blank view found.
import assert from 'node:assert/strict';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';
import { launchPuppeteerBrowser } from '../../../../src/runtime/shared/browser-launch.mjs';
import { installVirtualClock, VIRTUAL_CLOCK_ARGS } from './test-support/virtual-clock.mjs';
import { pageHearsReplyStyle } from './test-support/reply-style.mjs';

const CAPTURES = process.env.MIXDOG_TABLE_CAPTURES ?? '';

const HARNESS = `
  import { useRef } from 'react';
  import { createRoot } from 'react-dom/client';
  import { flushSync } from 'react-dom';
  import { transcriptRowNode } from './conversation-support';
  import { desktopStreamingTailSnapshotsEqual } from './desktop-snapshot-store';
  import { createSessionLaneStore, useSessionLane } from './session-lane-store';
  import { TranscriptAssistantRow } from './TranscriptAssistantRow';
  import { transcriptReach } from './transcript-flow-virtualizer';
  import { TranscriptList } from './TranscriptList';
  import { useStreamingTail, useTranscriptRows } from './use-conversation-rows';
  import { useTranscriptFollow } from './use-transcript-follow';
  import { transcriptUnsettled } from './test-support/transcript-settle.mjs';

  window.mixdogDesktop = {};
  const store = createSessionLaneStore();
  const root = createRoot(document.getElementById('root'));
  const noop = () => {};
  // The mounted list's content.
  const pane = { content: null };

  function Shell({ sessionId }) {
    const snapshot = useSessionLane(sessionId, store, desktopStreamingTailSnapshotsEqual);
    const viewport = useRef(null);
    const content = useRef(null);
    pane.content = content;
    const scrollToEndRef = useRef(noop);
    const setAnchorBottomRef = useRef(noop);
    const follow = useTranscriptFollow({ viewport, content, sessionKey: sessionId, scrollToEndRef, setAnchorBottomRef });
    const items = snapshot?.items ?? [];
    const { activeStreamingTail, settledRowItems } = useStreamingTail(snapshot?.streamingTail, items);
    const { settledTurnKeys, transcriptRows } = useTranscriptRows({
      identity: sessionId,
      sessionKey: sessionId,
      settledItems: items,
      settledRowItems,
      failedTurnKeys: [],
      precomputedTurnKeys: null,
      pendingItems: [],
      liveItem: activeStreamingTail,
      busy: Boolean(snapshot?.busy),
      commandBusy: false,
      commandActivityVisible: false,
      optimisticActivityStartedAt: 0,
    });
    const renderRow = (row) => transcriptRowNode(row, {
      disclosureScope: sessionId,
      optimisticActivityStartedAt: 0,
      readOnly: false,
      renderAssistantRow: (props) => <TranscriptAssistantRow {...props} />,
      retryDisabled: true,
      settledItems: items,
      settledTurnKeys,
      snapshot: snapshot ?? { sessionId },
      onRetryTurn: noop,
      onOpenSettings: noop,
    });
    return <section className="conversation">
      <div className="transcript-shell">
        <div className="transcript" ref={viewport} role="log" onScroll={follow.handleScroll}
          onWheel={follow.handleWheel} onPointerDown={follow.handlePointerDown}
          onPointerMove={follow.handlePointerMove} onPointerUp={follow.handlePointerUp}
          onPointerCancel={follow.handlePointerUp}>
          <div className="thread">
            <TranscriptList sessionKey={sessionId} rows={transcriptRows} viewport={viewport} content={content}
              shouldAnchorBottom={follow.following}
              scrollToEndRef={scrollToEndRef} setAnchorBottomRef={setAnchorBottomRef}
              markProgrammaticScroll={follow.markProgrammaticScroll} hasScrollGesture={follow.hasScrollGesture}
              hasTouchScroll={follow.hasTouchScroll}
              onSelectionAutoScroll={follow.handleSelectionAutoScroll} renderRow={renderRow} />
          </div>
        </div>
      </div>
    </section>;
  }

  let current = '';
  let items = [];
  function publish(tail) {
    store.apply({
      sessionId: current,
      frameSource: 'live',
      snapshot: { sessionId: current, items, streamingTail: tail, busy: Boolean(tail) },
    });
  }

  // Where the view stands, the rows' boxes and which blocks are parked.
  const layout = () => {
    const viewport = document.querySelector('.transcript');
    return JSON.stringify([
      viewport.scrollTop,
      viewport.scrollHeight,
      viewport.clientHeight,
      [...document.querySelectorAll('.transcript-virtual-row')].map((row) =>
        [row.dataset.index, row.style.top, row.getBoundingClientRect().height]),
      [...document.querySelectorAll('[data-md-parked]')].map((block) => block.getAttribute('data-md-parked')),
    ]);
  };
  // What still keeps the cases from reading the page: the list (transcript-settle.mjs); a reply still marked streaming,
  // revealing or draining (the cases read a completed reply); a fade still running (the virtual clock's own check).
  const unsettled = () =>
    transcriptUnsettled(document.querySelector('.transcript'), pane.content.current) ||
    (document.querySelector('.message.streaming') ? 'a reply still streams' : '') ||
    (window.virtualClockAnimating() ? 'a fade still runs' : '');
  // The cap only a page that never settles reaches: 600 virtual frames are 10 s of page time, many times a fade
  // (150 ms) or a reveal's lag (550 ms), and at the virtual clock's two real frames each they stay inside puppeteer's
  // 180 s protocol timeout down to 6.7 real frames a second.
  const SETTLE_FRAMES = 600;
  // Resolves '' in the first frame with nothing to wait for whose layout reads back as the frame before it; past the
  // cap, with what never settled.
  window.settled = () => new Promise((resolve) => {
    let before = '';
    let count = 0;
    const check = () => {
      const waits = unsettled();
      const now = waits ? '' : layout();
      count += 1;
      if (now && now === before) resolve('');
      else if (count >= SETTLE_FRAMES) resolve(waits || 'the layout still changes in frame ' + count);
      else {
        before = now;
        requestAnimationFrame(check);
      }
    };
    requestAnimationFrame(check);
  });
  // Whether the table's block parks within the same cap.
  window.tableParks = () => new Promise((resolve) => {
    let count = 0;
    const check = () => {
      const parked = window.tableBlock().hasAttribute('data-md-parked');
      count += 1;
      if (parked || count >= SETTLE_FRAMES) resolve(parked);
      else requestAnimationFrame(check);
    };
    check();
  });
  // Where, from the view's top, the blocks below a view at rest begin to park.
  window.reachEdge = () => {
    const { clientHeight } = document.querySelector('.transcript');
    return clientHeight + transcriptReach(clientHeight, 0).leastPx;
  };

  window.fixture = {
    mount(sessionId, prompt) {
      current = sessionId;
      items = [{ kind: 'user', id: 'prompt', text: prompt }];
      publish(null);
      flushSync(() => root.render(<Shell key={sessionId} sessionId={sessionId} />));
    },
    // Replays the chunks as lane frames 'gapMs' apart, then completes the
    // item 120 ms after the last one. From chunk 'holdFrom' on, the reader
    // holds the table in view once the paced reveal shows it.
    play(id, chunks, gapMs, holdFrom = Infinity) {
      return new Promise((resolve) => {
        let next = 0;
        let text = '';
        const step = () => {
          text += chunks[next];
          next += 1;
          publish({ kind: 'assistant', id, text, streaming: true });
          // The table's block id is learned while it is mounted.
          requestAnimationFrame(() => {
            if (!window.tableBlock() || next < holdFrom) return;
            window.placeTable();
            window.tableHeld = true;
          });
          if (next < chunks.length) {
            setTimeout(step, gapMs);
            return;
          }
          setTimeout(() => {
            items = [...items, { kind: 'assistant', id, text }];
            publish(null);
            resolve();
          }, 120);
        };
        step();
      });
    },
    prompt(id, text) {
      items = [...items, { kind: 'user', id, text }];
      publish(null);
    },
  };
`;

const PROBE = `
  window.viewport = () => document.querySelector('.transcript');
  // The table's block, mounted or parked (its box carries the block's id).
  let tableId = '';
  window.tableBlock = () => {
    const frame = document.querySelector('.markdown-table-frame');
    if (frame) {
      tableId = frame.getAttribute('data-md-unit') ?? frame.closest('[data-md-unit]')?.getAttribute('data-md-unit') ?? '';
    }
    return frame ?? document.querySelector('[data-md-parked="' + tableId + '"]');
  };
  window.tableTop = () => window.tableBlock().getBoundingClientRect().top - window.viewport().getBoundingClientRect().top;
  // The reply's top-level blocks in view: a parked box, or text painted at
  // less than full ink once every fade ended, is an empty area on screen.
  window.blankInView = () => {
    const view = window.viewport().getBoundingClientRect();
    const blank = [];
    for (const markdown of document.querySelectorAll('.markdown')) {
      for (const block of markdown.children) {
        const rect = block.getBoundingClientRect();
        if (rect.height <= 0 || rect.bottom <= view.top || rect.top >= view.bottom) continue;
        const label = block.getAttribute('data-md-parked') ?? block.getAttribute('data-md-unit') ?? block.tagName;
        if (block.hasAttribute('data-md-parked')) {
          blank.push({ parked: label, top: Math.round(rect.top - view.top), height: Math.round(rect.height) });
          continue;
        }
        const walker = document.createTreeWalker(block, NodeFilter.SHOW_TEXT);
        for (let node = walker.nextNode(); node; node = walker.nextNode()) {
          if (!/\\S/.test(node.nodeValue ?? '')) continue;
          let opacity = 1;
          for (let element = node.parentElement; element && element !== markdown; element = element.parentElement) {
            opacity *= Number(getComputedStyle(element).opacity);
          }
          if (opacity < 0.99) {
            blank.push({ faded: label, opacity, text: node.nodeValue.slice(0, 24) });
            break;
          }
        }
      }
    }
    return blank;
  };
  // Scrolls the transcript so the table's top sits 'offset' px into the view.
  window.placeTable = (offset = 80) => {
    window.viewport().scrollTop += window.tableTop() - offset;
  };
  window.revealTable = (offset = 80) => {
    window.placeTable(offset);
    return window.settled();
  };
  window.scrollToRatio = (ratio) => {
    const viewport = window.viewport();
    const target = (viewport.scrollHeight - viewport.clientHeight) * ratio;
    // The reader's wheel is behind the move: one no input vouches for is put back at the followed end.
    const deltaY = target < viewport.scrollTop ? -120 : 120;
    viewport.dispatchEvent(new WheelEvent('wheel', { deltaY, bubbles: true, cancelable: true }));
    viewport.scrollTop = target;
    return window.settled();
  };
`;

const filler = (count, seed) =>
  Array.from(
    { length: count },
    (_, index) =>
      `(${index + seed}) 빌드 로그와 테스트 결과를 다시 확인했습니다. The renderer keeps the transcript rows measured and the reader's place steady while the reply grows, and paragraph ${index + seed} restates the result in more words so it wraps over several lines.`
  ).join('\n\n');

const TABLE = [
  '| 항목 | 내용 |',
  '| --- | --- |',
  ...Array.from(
    { length: 8 },
    (_, index) =>
      `| **영역 ${index + 1}** | 지금까지 본 것은 **${index + 1}번째 변경**이고, this cell is long enough to wrap across the column so the row takes more than one line of text in the table |`
  ),
].join('\n');

const AFTER_TABLE =
  '이 표 아래 문단은 표가 끝난 뒤에 이어지는 설명입니다. The paragraph after the table closes the comparison.';

const REPLY = [
  filler(24, 1),
  '…Rust 전체 테스트를 시작했습니다.',
  '**지금까지 본 것과 이번에 새로 보는 것**',
  TABLE,
  AFTER_TABLE,
  filler(14, 40),
].join('\n\n');

/** The text streamed a block (with the blank line after it) at a time. */
const blocksOf = (text) => text.split(/(?<=\n\n)/);

async function buildAssets() {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  const assets = { loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' } };
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: HARNESS },
      outfile: 'transcript-table-visible.js',
      bundle: true,
      write: false,
      format: 'iife',
      jsx: 'automatic',
      logLevel: 'error',
      define: { 'process.env.NODE_ENV': '"production"' },
      ...assets,
      plugins: [
        {
          name: 'markdown-only-lazy-imports',
          setup(builder) {
            builder.onResolve({ filter: /.*/ }, (args) =>
              args.kind === 'dynamic-import' && !/^\.\/(markdown-ast|MarkdownBody)$/.test(args.path)
                ? { path: args.path, external: true }
                : null
            );
          },
        },
      ],
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents:
          '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css";',
      },
      outfile: 'transcript-table-visible.css',
      bundle: true,
      write: false,
      ...assets,
    }),
  ]);
  const script = bundle.outputFiles.find((file) => file.path.endsWith('.js')).text;
  const css = [styles.outputFiles[0], ...bundle.outputFiles.filter((file) => file.path.endsWith('.css'))]
    .map((file) => file.text)
    .join('\n');
  return { script, css };
}

/** A page with the reply streamed in and completed, its fades over and its
 *  far blocks parked. */
async function openReply(t, browser, assets, { session, prompt = 'Compare the runs.', width = 900, holdFrom }) {
  const page = await browser.newPage();
  await pageHearsReplyStyle(page);
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.bringToFront();
  await page.setViewport({ width, height: 560 });
  await page.setContent(
    '<!doctype html><html><head></head><body><div id="surface"><div id="root"></div></div></body></html>'
  );
  await installVirtualClock(page);
  await page.addStyleTag({ content: assets.css });
  await page.addStyleTag({
    content: '#surface, #root { position: fixed; inset: 0; display: flex; container-type: size; }',
  });
  await page.addScriptTag({ content: assets.script });
  await page.evaluate(PROBE);
  t.after(() => page.close());
  const mounted = await page.evaluate(
    (id, text) => {
      window.fixture.mount(id, text);
      return window.settled();
    },
    session,
    prompt
  );
  assert.equal(mounted, '', `${session}: the mounted pane settles`);
  await page.evaluate((chunks, from) => window.fixture.play('reply', chunks, 30, from), blocksOf(REPLY), holdFrom);
  await settle(page, 'window.settled()', `${session}: the completed reply`);
  return { page, errors };
}

/** Runs `script`, which ends in a wait on window.settled(): the page settles, or the case fails with what never did. */
async function settle(page, script, label) {
  assert.equal(await page.evaluate(script), '', `${label}: the page settles`);
}

async function capture(page, name) {
  if (!CAPTURES) return;
  mkdirSync(CAPTURES, { recursive: true });
  await page.screenshot({ path: join(CAPTURES, `${name}.png`) });
}

async function expectShown(page, label) {
  const blank = await page.evaluate('window.blankInView()');
  if (blank.length > 0) await capture(page, `blank-${label.replace(/\W+/g, '-')}`);
  assert.deepEqual(blank, [], `${label}: every block in view shows its content`);
}

/** Blocks a scroll kept beyond the reach at rest leave once the view has rested a while. */
async function expectTableParked(page, label) {
  assert.ok(await page.evaluate('window.tableParks()'), `${label}: the table is parked`);
}

test('a table in view always shows its content', async (t) => {
  const assets = await buildAssets();
  const browser = await launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
    args: VIRTUAL_CLOCK_ARGS,
  });
  t.after(() => browser.close());

  await t.test('a parked box that stopped at the edge of the reach returns once it scrolls into view', async (t) => {
    const { page, errors } = await openReply(t, browser, assets, { session: 'table-edge' });
    await settle(page, 'window.scrollToRatio(0)', 'at the top');
    await expectTableParked(page, 'at the top');
    // The box's top exactly on the reach's far edge: the observer counts
    // the touching box as within reach.
    await settle(
      page,
      `(() => {
        const viewport = window.viewport();
        viewport.scrollTop += window.tableTop() - window.reachEdge();
        return window.settled();
      })()`,
      'at the reach edge'
    );
    const edge = await page.evaluate('window.tableTop() - window.reachEdge()');
    assert.equal(edge, 0, 'the table box touches the reach edge');
    // Then the reader scrolls on until the table is in the middle of the view.
    while ((await page.evaluate('window.tableTop()')) > 150) {
      await settle(page, 'window.viewport().scrollTop += 60; window.settled()', 'scrolled on from the reach edge');
    }
    await capture(page, 'table-scrolled-in-from-the-reach-edge');
    await expectShown(page, 'scrolled in from the reach edge');
    assert.deepEqual(errors, []);
  });

  await t.test('scrolled back to the table from every part of the reply', async (t) => {
    const { page, errors } = await openReply(t, browser, assets, { session: 'table-scroll', width: 640 });
    await expectShown(page, 'completed at the bottom');
    await settle(page, 'window.revealTable()', 'scrolled to the table');
    await expectShown(page, 'scrolled to the table');
    for (const ratio of [0, 1, 0.5, 0]) {
      await settle(page, `window.scrollToRatio(${ratio})`, `scrolled to ${ratio}`);
      await settle(page, 'window.revealTable(120)', `back to the table from ${ratio}`);
      await expectShown(page, `back to the table from ${ratio}`);
    }
    assert.deepEqual(errors, []);
  });

  await t.test('resized wider at the top and stepped through', async (t) => {
    const { page, errors } = await openReply(t, browser, assets, { session: 'table-resize', width: 640 });
    // Wider at the top: the text above takes fewer lines and every box below
    // was measured at the narrower width. The reader then steps down through
    // the whole reply.
    await settle(page, 'window.scrollToRatio(0)', 'at the top');
    await page.setViewport({ width: 1400, height: 560 });
    await settle(page, 'window.settled()', 'wider at the top');
    await expectShown(page, 'wider at the top');
    const steps = await page.evaluate('Math.ceil(window.viewport().scrollHeight / 90)');
    for (let step = 0; step < steps; step += 1) {
      await settle(page, 'window.viewport().scrollTop += 90; window.settled()', `wider, step ${step}`);
      await expectShown(page, `wider, step ${step}`);
    }
    for (const width of [640, 1200, 900]) {
      await page.setViewport({ width, height: 560 });
      await settle(page, 'window.settled()', `resized to ${width}`);
      await expectShown(page, `resized to ${width}`);
      await settle(page, 'window.revealTable()', `resized to ${width}, table revealed`);
      await expectShown(page, `resized to ${width}, table revealed`);
    }
    assert.deepEqual(errors, []);
  });

  await t.test('zoomed in and back', async (t) => {
    const { page, errors } = await openReply(t, browser, assets, { session: 'table-zoom', width: 640 });
    // Zoom: the CSS viewport shrinks and the device scale grows.
    const session = await page.createCDPSession();
    await settle(page, 'window.scrollToRatio(0)', 'at the top');
    await session.send('Emulation.setDeviceMetricsOverride', {
      width: 600,
      height: 373,
      deviceScaleFactor: 1.5,
      mobile: false,
    });
    await settle(page, 'window.settled()', 'zoomed in');
    await settle(page, 'window.revealTable()', 'zoomed in, table revealed');
    await expectShown(page, 'zoomed in');
    await session.send('Emulation.setDeviceMetricsOverride', {
      width: 900,
      height: 560,
      deviceScaleFactor: 1,
      mobile: false,
    });
    await settle(page, 'window.settled()', 'zoomed back');
    await expectShown(page, 'zoomed back');
    assert.deepEqual(errors, []);
  });

  await t.test('the surface hidden and shown again', async (t) => {
    const { page, errors } = await openReply(t, browser, assets, { session: 'table-hidden' });
    await settle(page, 'window.revealTable()', 'table revealed');
    // A surface hidden (another tab or session) and shown again elsewhere.
    for (const hide of ['display: none', 'content-visibility: hidden']) {
      await settle(page, 'window.scrollToRatio(1)', `at the end before ${hide}`);
      await settle(page, `document.getElementById('surface').style.cssText = '${hide}'; window.settled()`, hide);
      await page.evaluate('window.viewport().scrollTop -= 2000');
      await settle(
        page,
        `document.getElementById('surface').style.cssText = ''; window.settled()`,
        `shown again after ${hide}`
      );
      await expectShown(page, `shown again after ${hide}`);
      await settle(page, 'window.revealTable()', `shown again after ${hide}, table revealed`);
      await expectShown(page, `shown again after ${hide}, table revealed`);
    }
    assert.deepEqual(errors, []);
  });

  await t.test('the window minimized and restored at another place', async (t) => {
    const { page, errors } = await openReply(t, browser, assets, { session: 'table-minimized', width: 640 });
    const session = await page.createCDPSession();
    await settle(page, 'window.scrollToRatio(1)', 'at the end');
    const { windowId } = await session.send('Browser.getWindowForTarget');
    // The page is hidden once minimized, and shown again once restored.
    const visibility = (hidden) =>
      page.evaluate(
        (want) =>
          document.hidden === want ||
          new Promise((resolve) => {
            const seen = () => {
              if (document.hidden !== want) return;
              document.removeEventListener('visibilitychange', seen);
              resolve(true);
            };
            document.addEventListener('visibilitychange', seen);
          }),
        hidden
      );
    await session.send('Browser.setWindowBounds', { windowId, bounds: { windowState: 'minimized' } });
    await visibility(true);
    await page.evaluate('window.viewport().scrollTop = 0');
    await session.send('Browser.setWindowBounds', { windowId, bounds: { windowState: 'normal' } });
    await visibility(false);
    await settle(page, 'window.settled()', 'window restored');
    await settle(page, 'window.revealTable()', 'window restored, table revealed');
    await expectShown(page, 'window restored');
    assert.deepEqual(errors, []);
  });

  await t.test('the next turn arrives while the table is in view', async (t) => {
    const { page, errors } = await openReply(t, browser, assets, { session: 'table-next-turn', width: 640 });
    await settle(page, 'window.revealTable()', 'table revealed');
    await settle(page, `window.fixture.prompt('next', 'And the next run?'); window.settled()`, 'the next message');
    await expectShown(page, 'the next message arrived');
    await page.evaluate((chunks) => window.fixture.play('reply-2', chunks, 30), blocksOf(filler(6, 90)));
    await settle(page, 'window.settled()', 'the next reply');
    await settle(page, 'window.revealTable()', 'after the next reply, table revealed');
    await expectShown(page, 'after the next reply');
    assert.deepEqual(errors, []);
  });

  await t.test('paragraphs of the reply keep the block gap between them', async (t) => {
    const { page, errors } = await openReply(t, browser, assets, { session: 'block-gap' });
    await settle(page, 'window.scrollToRatio(0)', 'at the top');
    const gap = await page.evaluate(`(() => {
      const [first, second] = document.querySelectorAll('.markdown > .markdown-unit > p');
      return second.getBoundingClientRect().top - first.getBoundingClientRect().bottom;
    })()`);
    // `.message-body p` (12-transcript.css): one 14px block-gap unit.
    assert.equal(gap, 14);
    assert.deepEqual(errors, []);
  });

  await t.test('the turn ends with the table on screen', async (t) => {
    // Once the table streamed in, the reader holds it in view to the end.
    const holdFrom = blocksOf(REPLY).findIndex((block) => block.startsWith(AFTER_TABLE)) + 1;
    const { page, errors } = await openReply(t, browser, assets, { session: 'table-on-screen', holdFrom });
    assert.equal(await page.evaluate('window.tableHeld'), true, 'the reader held the table while the reply streamed');
    await expectShown(page, 'settled with the table in view');
    for (const ratio of [0, 1]) {
      await settle(page, `window.scrollToRatio(${ratio})`, `scrolled to ${ratio}`);
      await settle(page, 'window.revealTable(40)', `back to the table from ${ratio}`);
      await expectShown(page, `back to the table from ${ratio}`);
    }
    assert.deepEqual(errors, []);
  });
});
