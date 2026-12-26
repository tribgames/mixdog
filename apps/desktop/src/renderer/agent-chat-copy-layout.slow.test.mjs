// A bot chat's reply actions (Copy response, ⋯) in real Chrome: the desktop's 24px icons revealed on hover, a phone's 28px
// compact-tier boxes resting shown, and on the narrowest screens at large text they overlap neither their bubble, the
// time, nor a neighbour, and take no width from the bubble's words.
import assert from 'node:assert/strict';
import test from 'node:test';
import puppeteer from 'puppeteer-core';
import { launchPuppeteerBrowser } from '../../../../src/runtime/shared/browser-launch.mjs';
import { preloadSyncMarkdownParser } from './markdown-worker-client.ts';
import { appStyles } from './test-support/app-styles.mjs';
import { installTestDom } from './test-support/test-dom.mjs';
import { pageHearsReplyStyle } from './test-support/reply-style.mjs';

const { restore } = installTestDom(null, {
  html: '<!doctype html><body><main></main></body>',
  jsdom: { pretendToBeVisual: true, url: 'http://localhost/' },
  expose: ['navigator', 'Node', 'Element', 'HTMLElement', 'MutationObserver', 'Event'],
  globals: {
    ResizeObserver: class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  },
});
test.after(() => restore());

const { default: React, act } = await import('react');
const { createRoot } = await import('react-dom/client');
const { useConversationRowRenderer } = await import('./use-conversation-row-renderer.ts');

const HOME = 'sess_home_copy-layout';
const AT = new Date(2026, 11, 11, 23, 52).getTime();
const done = { kind: 'turndone', id: 'd1', status: 'completed', at: AT, elapsedMs: 4_000 };
const LONG =
  'The chart now reads its colours from the theme, so the legend and the bars match in both appearances. ' +
  'I also checked the export path: `chart-export.ts` keeps the same palette.';
const rows = [
  { _tag: 'UserMessage', key: 'u1', turnKey: 't1', item: { kind: 'user', id: 'u1', text: 'Fix the chart', at: AT } },
  // A turn's closing reply, the last of its run: the copy ends the time's line.
  {
    _tag: 'AssistantPart',
    key: 'footed',
    turnKey: 't1',
    item: { kind: 'assistant', id: 'a1', text: LONG, at: AT },
    completion: done,
  },
  { _tag: 'UserMessage', key: 'u2', turnKey: 't2', item: { kind: 'user', id: 'u2', text: 'Thanks', at: AT } },
  // A short closing reply a later turn's reply in the same minute follows: no time under it, the copy beside it.
  {
    _tag: 'AssistantPart',
    key: 'beside',
    turnKey: 't2',
    item: { kind: 'assistant', id: 'a2', text: 'Done.', at: AT },
    completion: { ...done, id: 'd2' },
  },
  // A reply as wide as a bubble gets, in the same place.
  {
    _tag: 'AssistantPart',
    key: 'wide',
    turnKey: 't3',
    item: { kind: 'assistant', id: 'a3', text: LONG, at: AT },
    completion: { ...done, id: 'd3' },
  },
  {
    _tag: 'AssistantPart',
    key: 'next',
    turnKey: 't4',
    item: { kind: 'assistant', id: 'a4', text: LONG, at: AT },
    completion: { ...done, id: 'd4' },
  },
];

async function chatMarkup(phone) {
  window.matchMedia = (query) => ({
    matches: phone && (query === '(pointer: coarse)' || query === '(hover: none)'),
    addEventListener() {},
    removeEventListener() {},
  });
  function Rows() {
    const { renderTranscriptRow } = useConversationRowRenderer({
      snapshot: { sessionId: HOME },
      disclosureScope: HOME,
      readOnly: false,
      transitioning: false,
      renderAssistantRow: undefined,
      onOpenSettings() {},
      settledItems: rows.map((row) => row.item),
      settledTurnKeys: rows.map((row) => row.turnKey),
      optimisticActivityStartedAt: 0,
      submit: async () => true,
      questionCard: null,
      agentMode: true,
    });
    return rows.map((row, index) =>
      React.createElement(
        'div',
        // Stacked in flow: the list places its rows absolutely.
        { key: row.key, className: 'transcript-virtual-row', style: { position: 'relative' } },
        React.createElement(
          'div',
          { className: 'transcript-virtual-row-content', 'data-tag': row._tag, id: row.key },
          renderTranscriptRow(row, index, rows)
        )
      )
    );
  }
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement(Rows)));
  const html = host.innerHTML;
  await act(async () => root.unmount());
  host.remove();
  return html;
}

const measure = (page) =>
  page.evaluate(async () => {
    await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    const rect = (node) => node.getBoundingClientRect();
    const meets = (a, b) =>
      a.left < b.right - 0.5 && b.left < a.right - 0.5 && a.top < b.bottom - 0.5 && b.top < a.bottom - 0.5;
    const others = [
      ...document.querySelectorAll('.message-body, .mx-chat-time, .message-time, .message-actions, .mx-chat-name'),
    ];
    const out = {};
    for (const id of ['footed', 'beside', 'wide']) {
      const content = document.getElementById(id);
      const actions = [...content.querySelectorAll('.mx-chat-actions .message-actions')];
      const boxes = actions.map(rect);
      const time = content.querySelector('.mx-chat-foot > .mx-chat-time');
      const row = rect(content);
      const bubble = rect(content.querySelector('.message-body'));
      out[id] = {
        sizes: boxes.map((box) => `${box.width}x${box.height}`),
        shown: actions.every(
          (action) => getComputedStyle(action).opacity === '1' && getComputedStyle(action).pointerEvents === 'auto'
        ),
        // No action's box meets a bubble, a time, another action or a name.
        clear: actions.every((action, at) => others.every((node) => node === action || !meets(boxes[at], rect(node)))),
        // In flow: inside its own row and on the screen.
        inRow: boxes.every((box) => box.top >= row.top - 0.5 && box.bottom <= row.bottom + 0.5),
        onScreen: boxes.every((box) => box.left >= 0 && box.right <= innerWidth + 0.5),
        place: boxes.every((box) =>
          time
            ? Math.abs(rect(time).top + rect(time).height / 2 - (box.top + box.height / 2)) < 1 &&
              box.left >= rect(time).right
            : box.left >= bubble.right
        ),
        wordsKeepWidth:
          id !== 'wide' || Math.abs(bubble.width - rect(document.querySelector('#next .message-body')).width) < 0.01,
      };
    }
    return out;
  });

test('a bot chat’s reply actions: 28px resting shown on a phone, 24px on hover on the desktop, clear of everything', async (t) => {
  await preloadSyncMarkdownParser();
  const css = await appStyles();
  const browser = await launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  await pageHearsReplyStyle(page);
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  const expected = (size, shown) => {
    const each = {
      sizes: [`${size}x${size}`, `${size}x${size}`],
      shown,
      clear: true,
      inRow: true,
      onScreen: true,
      place: true,
      wordsKeepWidth: true,
    };
    return { footed: each, beside: each, wide: each };
  };

  const phone = await chatMarkup(true);
  // The app's narrowest page is 320px (styles.css body); a fold's cover screen can be narrower.
  for (const screen of [280, 320, 412]) {
    await page.setViewport({ width: screen, height: 900, hasTouch: true });
    for (const scale of ['', '--mx-ui-scale:1.5;--mx-chat-scale:1.3']) {
      await page.setContent(
        `<!doctype html><html data-mixdog-theme="dark" data-mixdog-mobile-tabs="true" style="${scale}"><body>
          <section class="conversation" data-chat-mode="agent" style="width:${screen}px">${phone}</section>
        </body></html>`
      );
      await page.addStyleTag({ content: css });
      const where = `${screen}px ${scale ? 'large' : 'default'} text`;
      assert.deepEqual(await measure(page), expected(28, true), `${where}: at rest`);
      await page.focus('#footed .response-copy');
      assert.deepEqual(await measure(page), expected(28, true), `${where}: tapped`);
    }
  }

  await page.setViewport({ width: 900, height: 900 });
  if (!(await page.evaluate(() => matchMedia('(hover: hover) and (pointer: fine)').matches))) {
    t.diagnostic('no hover-capable pointer on this runner: the desktop hover reveal not checked');
    return;
  }
  await page.setContent(
    `<!doctype html><html data-mixdog-theme="dark"><body>
      <section class="conversation" data-chat-mode="agent" style="width:800px">${await chatMarkup(false)}</section>
    </body></html>`
  );
  await page.addStyleTag({ content: css });
  await page.mouse.move(0, 890);
  const idle = await measure(page);
  assert.deepEqual(idle, expected(24, false), 'desktop: hidden at rest, its room kept');
  for (const id of ['footed', 'beside', 'wide']) {
    await page.hover(`#${id} .message-body`);
    assert.equal((await measure(page))[id].shown, true, `desktop ${id}: hovering the bubble shows it`);
  }
});
