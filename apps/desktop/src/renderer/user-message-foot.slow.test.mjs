import assert from 'node:assert/strict';
import test from 'node:test';
import puppeteer from 'puppeteer-core';
import { launchPuppeteerBrowser } from '../../../../src/runtime/shared/browser-launch.mjs';
import { appStyles } from './test-support/app-styles.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

// A user message's actions and steer line share one 24px line inside the 36px room a prompt has under its bubble
// (12-transcript.css, "Questions get a line and a half of breathing room"): never a second line of their own, whether the
// actions rest hidden, show on hover or show on keyboard focus, on the desktop and on the phone.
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
const { TranscriptRow } = await import('./transcript-row.tsx');
const { MessageUndoProvider } = await import('./message-undo.tsx');
const { setHistoryPositions } = await import('../../../../packages/protocol-client/src/rows.ts');

const ROOM = 36;
const steer = {
  actions: { sendNow() {}, cancel() {}, edit() {}, retry() {} },
  draft: { current: null },
  canSendNow: true,
  way: 'now',
  chooseWay() {},
};
const sentAt = Date.UTC(2026, 0, 5, 11, 15);
const items = {
  prompt: setHistoryPositions(
    { kind: 'user', id: 'm1', text: 'Fix the chart colours', at: sentAt },
    'pos-m1',
    'pos-m1'
  ),
  steered: { kind: 'user', id: 's1', text: 'Also check the legend', at: sentAt, steer: 'held' },
};

/** The rows as the app renders them, touch (coarse pointer, phone marker) or not. */
async function rowsMarkup(phone) {
  window.matchMedia = (query) => ({
    matches: phone && (query === '(pointer: coarse)' || query === '(hover: none)'),
    addEventListener() {},
    removeEventListener() {},
  });
  if (phone) document.documentElement.setAttribute('data-mixdog-mobile-tabs', 'true');
  else document.documentElement.removeAttribute('data-mixdog-mobile-tabs');
  window.mixdogDesktop = {
    previewUndo: async () => ({}),
    undoToPoint: async () => ({}),
    abandonUndo: async () => ({}),
  };
  const element = document.createElement('div');
  document.body.append(element);
  const root = createRoot(element);
  await act(async () =>
    root.render(
      React.createElement(
        MessageUndoProvider,
        { enabled: true, steer, sessionId: `foot-${phone}` },
        ...Object.entries(items).map(([id, item]) =>
          React.createElement(
            'div',
            // Stacked in flow: the list places its rows absolutely.
            { key: id, className: 'transcript-virtual-row', style: { position: 'relative' } },
            React.createElement(
              'div',
              { className: 'transcript-virtual-row-content', 'data-tag': 'UserMessage', id },
              React.createElement(TranscriptRow, { item })
            )
          )
        )
      )
    )
  );
  const html = element.innerHTML;
  await act(async () => root.unmount());
  element.remove();
  return html;
}

test('a user message keeps one 24px line and 12px of room under its bubble for its actions and steer line', async (t) => {
  const css = await appStyles();
  const browser = await launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.setViewport({ width: 900, height: 700 });
  // The reveal fades in otherwise; its end state is what is measured.
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  // Headless Linux Chrome has no hover-capable pointer and CDP cannot emulate one, so `@media (hover: none)`
  // keeps user-message actions visible at rest (12-transcript.css); the rest-hidden state is observable on Windows and macOS only.
  const hoverPointer = await page.evaluate(() => matchMedia('(hover: hover)').matches);
  if (!hoverPointer) {
    assert.equal(process.platform, 'linux', 'only headless Linux Chrome may lack a hover-capable pointer');
    assert.equal(await page.evaluate(() => matchMedia('(hover: none)').matches), true);
    t.diagnostic('no hover-capable pointer on this runner: desktop rest-hidden state not checked');
  }

  const measure = (id) =>
    page.evaluate(async (id) => {
      const content = document.getElementById(id);
      // Hover state lands with the next frame.
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const box = (element) => element?.getBoundingClientRect();
      const bubble = box(content.querySelector('.message-body'));
      const actions = box(content.querySelector('.message-user-actions'));
      const timeLine = box(content.querySelector('.message-user-time'));
      const steerLine = box(content.querySelector('.message-steer'));
      const centre = (rect) => rect && rect.top + rect.height / 2;
      const control = content.querySelector('.message-user-actions .message-actions, .row-overflow-trigger');
      return {
        below: box(content).bottom - bubble.bottom,
        oneLine:
          Boolean(timeLine) &&
          Math.abs(centre(timeLine) - centre(actions)) < 1 &&
          (!steerLine || Math.abs(centre(steerLine) - centre(actions)) < 1),
        shown: getComputedStyle(control).opacity === '1',
      };
    }, id);

  for (const phone of [false, true]) {
    const markup = await rowsMarkup(phone);
    await page.setContent(
      `<!doctype html><html data-mixdog-theme="dark"${phone ? ' data-mixdog-mobile-tabs="true"' : ''}><body>
        <section class="conversation" style="width:800px"><button type="button" id="before">before</button>${markup}</section>
      </body></html>`
    );
    await page.addStyleTag({ content: css });
    for (const id of Object.keys(items)) {
      const where = `${phone ? 'phone' : 'desktop'} ${id}`;
      await page.mouse.move(0, 690);
      await page.focus('#before');
      const idle = await measure(id);
      const expectShown = phone || !hoverPointer;
      assert.equal(idle.below, ROOM, `${where}: at rest the row ends 36px under the bubble`);
      assert.equal(idle.oneLine, true, `${where}: the steer line and the actions share one line`);
      assert.equal(idle.shown, expectShown, `${where}: the actions rest ${expectShown ? 'shown' : 'hidden'}`);

      await page.hover(`#${id} .message-body`);
      const hovered = await measure(id);
      assert.deepEqual(hovered, { ...idle, shown: true }, `${where}: hover shows the actions and moves nothing`);

      await page.mouse.move(0, 690);
      await page.focus('#before');
      // Tab from the button before the rows to this row's first action.
      for (const rowId of Object.keys(items)) {
        await page.keyboard.press('Tab');
        if (rowId === id) break;
        const count = await page.evaluate(
          (rowId) => document.getElementById(rowId).querySelectorAll('button').length,
          rowId
        );
        for (let index = 1; index < count; index += 1) await page.keyboard.press('Tab');
      }
      assert.equal(
        await page.evaluate((id) => document.getElementById(id).contains(document.activeElement), id),
        true,
        `${where}: keyboard focus reached the row`
      );
      const focused = await measure(id);
      assert.deepEqual(
        focused,
        { ...idle, shown: true },
        `${where}: keyboard focus shows the actions and moves nothing`
      );
    }
  }
});
