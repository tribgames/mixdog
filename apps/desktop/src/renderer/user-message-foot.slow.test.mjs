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
const { TranscriptResponseFooter, TranscriptRow } = await import('./transcript-row.tsx');
const { CompletionStatus } = await import('./transcript-status.tsx');
const { withSessionWork, workOf } = await import('./test-support/session-work.mjs');
const { TurnLoopContext } = await import('./turn-loop.ts');
const { MessageUndoProvider } = await import('./message-undo.tsx');
const { AgentChatRow } = await import('./agent-chat-row.tsx');
const { setHistoryPositions } = await import('../../../../packages/protocol-client/src/rows.ts');

const ROOM = 36;
const steer = {
  actions: { sendNow() {}, cancel() {}, edit() {}, retry() {} },
  draft: { current: null },
  canSendNow: true,
};
const sentAt = new Date(2026, 11, 11, 23, 52).getTime();
const items = {
  prompt: setHistoryPositions(
    { kind: 'user', id: 'm1', text: 'Fix the chart colours', at: sentAt },
    'pos-m1',
    'pos-m1'
  ),
  steered: { kind: 'user', id: 's1', text: 'Also check the legend', steer: 'held', at: sentAt },
};
/** The phone's conversation column (390px screen, 12px insets). */
const PHONE_WIDTH = 366;

/** The rows as the app renders them, touch (coarse pointer, phone marker) or not; `chat`: as a bot chat's bubbles, each
 *  the last of its run (the time under it). */
async function rowsMarkup(phone, rows = items, chat = false) {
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
        ...Object.entries(rows).map(([id, item]) => {
          const row = React.createElement(TranscriptRow, { item, showTime: !chat });
          return React.createElement(
            'div',
            // Stacked in flow: the list places its rows absolutely.
            { key: id, className: 'transcript-virtual-row', style: { position: 'relative' } },
            React.createElement(
              'div',
              { className: 'transcript-virtual-row-content', 'data-tag': 'UserMessage', id },
              chat
                ? React.createElement(
                    AgentChatRow,
                    {
                      place: { side: 'user', speaker: '', first: true, last: true, at: item.at, newDay: false },
                      member: null,
                    },
                    row
                  )
                : row
            )
          );
        })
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
      const steerLine = box(content.querySelector('.message-steer'));
      const time = box(content.querySelector('.message-time'));
      const centre = (rect) => rect && rect.top + rect.height / 2;
      const control = content.querySelector('.message-user-actions .message-actions, .row-overflow-trigger');
      return {
        below: box(content).bottom - bubble.bottom,
        oneLine:
          (!steerLine || Math.abs(centre(steerLine) - centre(actions)) < 1) &&
          (!time || Math.abs(centre(time) - centre(actions)) < 1),
        // The actions end one 6px gap before the time begins, short of the bubble's right edge.
        beside: time ? Math.abs(time.left - actions.right - 6) < 0.5 && time.right <= bubble.right + 0.5 : null,
        time: content.querySelector('.message-time')?.textContent ?? null,
        shown: getComputedStyle(control).opacity === '1',
      };
    }, id);
  // A phone's actions take the compact tier (07-mobile-chrome.css): 28px boxes 2px apart, so the glyphs sit 30px apart
  // and 13px from the time, no box over a neighbour or the time, each glyph tapping its own action.
  const taps = (id) =>
    page.evaluate((id) => {
      const content = document.getElementById(id);
      const round = (value) => Math.round(value * 10) / 10;
      const buttons = [...content.querySelectorAll('.message-user-actions .message-actions')];
      const boxes = buttons.map((button) => button.getBoundingClientRect());
      const glyphs = buttons.map((button) => button.querySelector('svg').getBoundingClientRect());
      const time = content.querySelector('.message-time')?.getBoundingClientRect();
      const middle = (rect) => [rect.left + rect.width / 2, rect.top + rect.height / 2];
      const hit = (x, y) => document.elementFromPoint(x, y)?.closest('button');
      return {
        targets: boxes.map((rect) => `${rect.width}x${rect.height}`),
        glyphsApart: glyphs.slice(1).map((rect, index) => round(middle(rect)[0] - middle(glyphs[index])[0])),
        timeFromGlyph: time ? round(time.left - glyphs.at(-1).right) : null,
        glyphTaps: buttons.every((button, index) => hit(...middle(glyphs[index])) === button),
        clear:
          boxes.every((rect, index) => index === 0 || boxes[index - 1].right <= rect.left + 0.5) &&
          (!time || boxes.at(-1).right <= time.left + 0.5),
      };
    }, id);

  for (const phone of [false, true]) {
    const markup = await rowsMarkup(phone);
    await page.setContent(
      `<!doctype html><html data-mixdog-theme="dark"${phone ? ' data-mixdog-mobile-tabs="true"' : ''}><body>
        <section class="conversation" style="width:${phone ? PHONE_WIDTH : 800}px"><button type="button" id="before">before</button>${markup}</section>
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
      assert.equal(idle.oneLine, true, `${where}: the steer line, the time and the actions share one line`);
      // A message waiting to be sent has no time yet.
      const expectTime = id === 'prompt' ? new Intl.DateTimeFormat('en', { timeStyle: 'short' }).format(sentAt) : null;
      assert.equal(idle.time?.replace(/\s/g, ' ') ?? null, expectTime?.replace(/\s/g, ' ') ?? null, `${where}: time`);
      if (expectTime) assert.equal(idle.beside, true, `${where}: the actions sit right beside the time`);
      assert.equal(idle.shown, expectShown, `${where}: the actions rest ${expectShown ? 'shown' : 'hidden'}`);
      if (phone) {
        const seen = await taps(id);
        const count = seen.targets.length;
        assert.deepEqual(
          seen,
          {
            targets: Array(count).fill('28x28'),
            glyphsApart: Array(count - 1).fill(30),
            timeFromGlyph: expectTime ? 13 : null,
            glyphTaps: true,
            clear: true,
          },
          `${where}: compact boxes, each tappable, clear of each other and the time`
        );
        if (id === 'prompt') assert.equal(count, 2, `${where}: copy and undo`);
      }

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

test('a bot chat’s sent bubble keeps its time clear of its copy and undo on a fold cover screen, at rest and tapped, at default and large text', async (t) => {
  const css = await appStyles();
  const chatItems = { copyUndo: items.prompt, copyOnly: { kind: 'user', id: 'm2', text: 'Thanks', at: sentAt } };
  const browser = await launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  const measure = (id) =>
    page.evaluate(async (id) => {
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const content = document.getElementById(id);
      const time = content.querySelector('.mx-chat-time').getBoundingClientRect();
      const actions = [...content.querySelectorAll('.message-actions')];
      const boxes = actions.map((action) => action.getBoundingClientRect());
      const glyphs = actions.map((action) => action.querySelector('svg').getBoundingClientRect());
      const first = boxes[0];
      const last = boxes.at(-1);
      const centre = (rect) => rect.top + rect.height / 2;
      const middle = (rect) => rect.left + rect.width / 2;
      const round = (value) => Math.round(value * 10) / 10;
      const hit = (x, y) => document.elementFromPoint(x, y)?.closest('button');
      return {
        actions: actions.length,
        shown: actions.every((action) => getComputedStyle(action).opacity === '1'),
        // Each action's tap target, width by height.
        targets: boxes.map((box) => `${box.width}x${box.height}`),
        oneLine: Math.abs(centre(time) - centre(first)) < 1,
        // The time ends at least 4px short of the first action's box, and no box reaches over the next.
        clear:
          first.left - time.right >= 4 &&
          boxes.every((box, index) => index === 0 || boxes[index - 1].right <= box.left + 0.5),
        glyphsApart: glyphs.slice(1).map((glyph, index) => round(middle(glyph) - middle(glyphs[index]))),
        timeFromGlyph: round(glyphs[0].left - time.right),
        // A tap on each glyph reaches its own action.
        taps: actions.every((action, index) => hit(middle(glyphs[index]), centre(glyphs[index])) === action),
        onScreen: time.left >= 0 && last.right <= innerWidth,
      };
    }, id);
  // A phone's actions take the compact tier (07-mobile-chrome.css: --mx-touch-fixed, 28dp), the tier of the other marks
  // beside a line of text, so their glyphs sit 30px apart and 13px from the time; a mouse keeps the desktop's 24px icons,
  // 26px apart and 11px from the time.
  const expected = (count, size) => ({
    actions: count,
    shown: true,
    targets: Array(count).fill(`${size}x${size}`),
    oneLine: true,
    clear: true,
    glyphsApart: Array(count - 1).fill(size + 2),
    timeFromGlyph: 6 + (size - 14) / 2,
    taps: true,
    onScreen: true,
  });

  // The app's narrowest page is 320px (styles.css body); a fold's cover screen can be narrower.
  const markup = await rowsMarkup(true, chatItems, true);
  for (const screen of [280, 300, 320, 412]) {
    await page.setViewport({ width: screen, height: 700, hasTouch: true });
    for (const scale of ['', '--mx-ui-scale:1.5;--mx-chat-scale:1.3']) {
      await page.setContent(
        `<!doctype html><html data-mixdog-theme="dark" data-mixdog-mobile-tabs="true" style="${scale}"><body>
          <section class="conversation" data-chat-mode="agent" style="width:${screen}px">${markup}</section>
        </body></html>`
      );
      await page.addStyleTag({ content: css });
      assert.equal(await page.evaluate(() => matchMedia('(pointer: coarse)').matches), true, 'touch emulated');
      for (const [id, count] of [
        ['copyUndo', 2],
        ['copyOnly', 1],
      ]) {
        const where = `${screen}px ${scale ? 'large' : 'default'} text, ${id}`;
        assert.deepEqual(await measure(id), expected(count, 28), `${where}: at rest`);
        // A tap leaves the row hovered and focused.
        await page.focus(`#${id} .message-actions`);
        assert.deepEqual(await measure(id), expected(count, 28), `${where}: tapped`);
        await page.evaluate(() => document.activeElement.blur());
      }
    }
  }

  // A phone layout whose primary pointer is fine and hovers (a tablet with a mouse: surface-class.ts usesPhoneLayout):
  // hovered or focused, the time still keeps clear of the phone's actions.
  await page.setViewport({ width: 412, height: 700 });
  if (await page.evaluate(() => matchMedia('(hover: hover) and (pointer: fine)').matches)) {
    await page.setContent(
      `<!doctype html><html data-mixdog-theme="dark" data-mixdog-mobile-tabs="true"><body>
        <section class="conversation" data-chat-mode="agent" style="width:412px">${markup}</section>
      </body></html>`
    );
    await page.addStyleTag({ content: css });
    const room = async (id) => {
      const { actions, shown, oneLine, clear, onScreen } = await measure(id);
      return { actions, shown, oneLine, clear, onScreen };
    };
    for (const [id, count] of [
      ['copyUndo', 2],
      ['copyOnly', 1],
    ]) {
      const fits = { actions: count, shown: true, oneLine: true, clear: true, onScreen: true };
      await page.hover(`#${id} .message-body`);
      assert.deepEqual(await room(id), fits, `phone layout, fine pointer, ${id}: hovered`);
      await page.mouse.move(0, 690);
      await page.focus(`#${id} .message-actions`);
      assert.deepEqual(await room(id), fits, `phone layout, fine pointer, ${id}: focused`);
      await page.evaluate(() => document.activeElement.blur());
    }
  } else {
    t.diagnostic('no hover-capable pointer on this runner: the phone layout under a mouse not checked');
  }

  // A mouse: the actions rest hidden and the time makes room for them on hover.
  await page.setViewport({ width: 900, height: 700 });
  if (!(await page.evaluate(() => matchMedia('(hover: hover) and (pointer: fine)').matches))) {
    t.diagnostic('no hover-capable pointer on this runner: the desktop hover room not checked');
    return;
  }
  await page.setContent(
    `<!doctype html><html data-mixdog-theme="dark"><body>
      <section class="conversation" data-chat-mode="agent" style="width:800px">${await rowsMarkup(false, chatItems, true)}</section>
    </body></html>`
  );
  await page.addStyleTag({ content: css });
  for (const [id, count] of [
    ['copyUndo', 2],
    ['copyOnly', 1],
  ]) {
    await page.mouse.move(0, 690);
    assert.equal((await measure(id)).shown, false, `desktop ${id}: the actions rest hidden`);
    await page.hover(`#${id} .message-body`);
    assert.deepEqual(await measure(id), expected(count, 24), `desktop ${id}: hovered`);
  }
});

test('a reply footer at phone width keeps the changes, the time and copy on its one line; only the status gives way', async (t) => {
  const css = await appStyles();
  const endedAt = new Date(2026, 11, 11, 23, 58).getTime();
  const footer = React.createElement(TranscriptResponseFooter, {
    item: { kind: 'assistant', id: 'a1', text: 'Fixed the tests in 12 files; all pass.', at: endedAt - 60_000 },
    completion: { kind: 'turndone', id: 'd1', status: 'complete', toolCount: 12, elapsedMs: 876_000, at: endedAt },
    trailingAction: React.createElement(
      'button',
      { type: 'button', className: 'turn-changes-footer-pill' },
      React.createElement('span', null, '12 files changed')
    ),
  });
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement('article', { className: 'message assistant' }, footer)));
  const markup = host.innerHTML;
  await act(async () => root.unmount());
  host.remove();

  const browser = await launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.setViewport({ width: 900, height: 700 });
  for (const width of [800, PHONE_WIDTH]) {
    await page.setContent(
      `<!doctype html><html data-mixdog-theme="dark" data-mixdog-mobile-tabs="true"><body>
        <section class="conversation" style="width:${width}px">${markup}</section>
      </body></html>`
    );
    await page.addStyleTag({ content: css });
    const seen = await page.evaluate(() => {
      const box = (selector) => document.querySelector(selector).getBoundingClientRect();
      const centre = (rect) => rect.top + rect.height / 2;
      const row = box('.response-footer');
      const parts = ['.turn-status', '.turn-changes-footer-pill', '.response-time', '.response-copy'].map(box);
      const time = document.querySelector('.response-time');
      const pill = document.querySelector('.turn-changes-footer-pill');
      return {
        oneLine: parts.every((part) => Math.abs(centre(part) - centre(parts[0])) < 1),
        inside: parts.every((part) => part.left >= row.left - 0.5 && part.right <= row.right + 0.5),
        inOrder: parts.every((part, index) => index === 0 || part.left >= parts[index - 1].right),
        timeWhole: time.scrollWidth <= time.clientWidth,
        pillWhole: pill.scrollWidth <= pill.clientWidth,
        time: time.textContent.replace(/\s/g, ' '),
      };
    });
    const expected = new Intl.DateTimeFormat('en', { timeStyle: 'short' }).format(endedAt).replace(/\s/g, ' ');
    assert.deepEqual(
      seen,
      { oneLine: true, inside: true, inOrder: true, timeWhole: true, pillWhole: true, time: expected },
      `${width}px`
    );
  }
});

test('the reply’s end time takes the sent message’s time style, its completed and waiting phrases the live band’s size, and their icon and row follow', async (t) => {
  const css = await appStyles();
  const endedAt = new Date(2026, 11, 11, 23, 58).getTime();
  const waitingEnd = { kind: 'turndone', id: 'w1', status: 'complete', toolCount: 3, elapsedMs: 40_000, at: endedAt };
  const markup = async (element) => {
    const host = document.createElement('div');
    document.body.append(host);
    const root = createRoot(host);
    await act(async () => root.render(element));
    const html = host.innerHTML;
    await act(async () => root.unmount());
    host.remove();
    return html;
  };
  window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  const prompt = await markup(
    React.createElement(
      MessageUndoProvider,
      { enabled: true, steer, sessionId: 'foot-time' },
      React.createElement(
        'div',
        { className: 'transcript-virtual-row-content', 'data-tag': 'UserMessage', id: 'prompt' },
        React.createElement(TranscriptRow, { item: items.prompt, showTime: true })
      )
    )
  );
  const reply = await markup(
    React.createElement(
      'article',
      { className: 'message assistant', id: 'reply' },
      React.createElement(TranscriptResponseFooter, {
        item: { kind: 'assistant', id: 'a1', text: 'Fixed.', at: endedAt - 60_000 },
        completion: { kind: 'turndone', id: 'd1', status: 'complete', toolCount: 2, elapsedMs: 18_000, at: endedAt },
      })
    )
  );
  const waiting = await markup(
    React.createElement(
      TurnLoopContext.Provider,
      { value: { ends: new Map([['w1', { continues: false }]]) } },
      React.createElement(
        'div',
        { className: 'response-footer-trailing response-footer', id: 'waiting' },
        withSessionWork(waitingEnd, workOf({ agent: 2 }), React.createElement(CompletionStatus, { item: waitingEnd }))
      )
    )
  );
  // The same end once a later turn of its loop follows it: each turn keeps its own phrase and time.
  const continued = await markup(
    React.createElement(
      TurnLoopContext.Provider,
      { value: { ends: new Map([['d1', { continues: true, waiting: null }]]) } },
      React.createElement(
        'article',
        { className: 'message assistant', id: 'continued' },
        React.createElement(TranscriptResponseFooter, {
          item: { kind: 'assistant', id: 'a1', text: 'Fixed.', at: endedAt - 60_000 },
          completion: { kind: 'turndone', id: 'd1', status: 'complete', toolCount: 2, elapsedMs: 18_000, at: endedAt },
        })
      )
    )
  );

  const browser = await launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.setViewport({ width: 900, height: 700 });
  await page.setContent(
    `<!doctype html><html data-mixdog-theme="dark"><body>
      <section class="conversation" style="width:800px">${prompt}${reply}${continued}${waiting}</section>
    </body></html>`
  );
  await page.addStyleTag({ content: css });
  const seen = await page.evaluate(() => {
    const style = (selector) => {
      const computed = getComputedStyle(document.querySelector(selector));
      return {
        size: computed.fontSize,
        line: computed.lineHeight,
        color: computed.color,
        numerals: computed.fontVariantNumeric,
      };
    };
    const fits = (rowSelector) => {
      const row = document.querySelector(rowSelector);
      const box = row.getBoundingClientRect();
      const parts = [
        ...row.querySelectorAll('.turn-status-icon, .turn-status-dots, .turn-status > span, small, .response-time'),
      ];
      return {
        height: box.height,
        inside: parts.every((part) => {
          const rect = part.getBoundingClientRect();
          return rect.top >= box.top - 0.5 && rect.bottom <= box.bottom + 0.5;
        }),
        // The text parts: the phrase cuts with an ellipsis, so a smaller line box would clip its glyphs.
        whole: [...row.querySelectorAll('.turn-status > span:not(.turn-status-dots), small, .response-time')].every(
          (part) => part.scrollHeight <= part.clientHeight
        ),
        centred: parts.every((part) => {
          const rect = part.getBoundingClientRect();
          return Math.abs(rect.top + rect.height / 2 - (box.top + box.height / 2)) <= 1;
        }),
      };
    };
    // The live band's text spec, read from the tokens it is written in.
    const probe = document.createElement('span');
    probe.style.cssText = 'font-size: var(--mx-font-ui); line-height: var(--mx-line-ui)';
    document.body.append(probe);
    const band = { size: getComputedStyle(probe).fontSize, line: getComputedStyle(probe).lineHeight };
    probe.remove();
    return {
      band,
      weight: getComputedStyle(document.querySelector('#waiting .turn-status > span:not(.turn-status-dots)'))
        .fontWeight,
      sent: style('#prompt .message-time'),
      clock: style('#reply .response-time'),
      status: style('#reply .turn-status.complete > span'),
      waiting: style('#waiting .turn-status.complete > span'),
      body: getComputedStyle(document.querySelector('#prompt .message-body')).fontSize,
      replyRow: fits('#reply .response-footer'),
      slots: ['#reply', '#continued'].map((id) => {
        const footer = document.querySelector(`${id} .response-footer`);
        return {
          phrase: Boolean(footer.querySelector('.turn-status')),
          time: Boolean(footer.querySelector('.response-time')),
          lead: getComputedStyle(footer).marginTop,
          height: footer.getBoundingClientRect().height,
        };
      }),
      waitingRow: fits('#waiting'),
      waitingText: document.querySelector('#waiting .turn-status').textContent,
      duration: document.querySelector('#reply .turn-status-elapsed')
        ? getComputedStyle(document.querySelector('#reply .turn-status-elapsed')).color
        : null,
      dots: getComputedStyle(document.querySelector('#waiting .turn-status-dots')).overflow,
    };
  });
  const { sent } = seen;
  t.diagnostic(JSON.stringify(seen));
  assert.equal(sent.size, '12px', 'the sent message’s time is 12px');
  assert.deepEqual(
    seen.slots,
    [
      { phrase: true, time: true, lead: '16px', height: 24 },
      { phrase: true, time: true, lead: '16px', height: 24 },
    ],
    'a completed turn keeps its 16px status lead, a turn of a loop a later turn follows included'
  );
  assert.deepEqual(seen.clock, sent, 'the reply’s clock: same size, line, ink and numerals as the sent time');
  // The completed phrase keeps the live band's size; only the end time beside it is the smaller face.
  assert.equal(seen.status.size, seen.band.size, 'status phrase size');
  assert.equal(seen.status.line, seen.band.line, 'status phrase line height');
  assert.equal(seen.status.numerals, sent.numerals, 'status phrase numerals');
  // The waiting row is the live band standing still: the band's size and line for its phrase.
  assert.notEqual(seen.band.size, sent.size, 'the live band is larger than the sent time');
  assert.equal(seen.waiting.size, seen.band.size, 'waiting size');
  assert.equal(seen.waiting.line, seen.band.line, 'waiting line height');
  assert.equal(seen.waiting.numerals, sent.numerals, 'waiting numerals');
  assert.equal(seen.weight, '500', 'the waiting phrase carries the band’s medium weight');
  assert.equal(seen.body, '15px', 'message text stays 15px');
  for (const row of ['replyRow', 'waitingRow']) {
    assert.deepEqual(seen[row], { height: 24, inside: true, whole: true, centred: true }, row);
  }
  assert.equal(seen.waitingText, 'Waiting on 2 agents', 'the wait names its work, with no loop clock');
  assert.equal(
    seen.duration,
    null,
    'the duration in “Worked for 18s” takes its label’s ink; only the end time is a clock'
  );
  assert.equal(seen.dots, 'visible', 'the waiting dots hop out of their line box unclipped');
});

test('a reply footer at the largest UI size and chat text keeps every part inside its 310px row: the changes give way after the status', async (t) => {
  const css = await appStyles();
  const endedAt = new Date(2026, 11, 11, 23, 58).getTime();
  const footer = React.createElement(TranscriptResponseFooter, {
    item: { kind: 'assistant', id: 'a1', text: 'Fixed the tests in 12 files; all pass.', at: endedAt - 60_000 },
    completion: { kind: 'turndone', id: 'd1', status: 'complete', toolCount: 12, elapsedMs: 876_000, at: endedAt },
    trailingAction: React.createElement(
      'button',
      { type: 'button', className: 'turn-changes-footer-pill' },
      React.createElement('span', null, '12 files changed')
    ),
  });
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(React.createElement('article', { className: 'message assistant' }, footer)));
  const markup = host.innerHTML;
  await act(async () => root.unmount());
  host.remove();

  const browser = await launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.setViewport({ width: 900, height: 700 });
  // Settings → Theme → UI size at its largest (150%) and Extra large chat text (chat-text-size-preference.ts).
  await page.setContent(
    `<!doctype html><html data-mixdog-theme="dark" style="--mx-ui-scale:1.5;--mx-chat-scale:1.3"><body>
      <section class="conversation transcript" style="width:310px">${markup}</section>
    </body></html>`
  );
  await page.addStyleTag({ content: css });
  // The row is 310px wide: the section's width less what the message insets it by.
  const inset = await page.evaluate(
    () => 310 - document.querySelector('.response-footer').getBoundingClientRect().width
  );
  await page.setContent(
    `<!doctype html><html data-mixdog-theme="dark" style="--mx-ui-scale:1.5;--mx-chat-scale:1.3"><body>
      <section class="conversation transcript" style="width:${310 + inset}px">${markup}</section>
    </body></html>`
  );
  await page.addStyleTag({ content: css });
  const seen = await page.evaluate(() => {
    const box = (selector) => document.querySelector(selector).getBoundingClientRect();
    const row = box('.response-footer');
    const names = ['.turn-status-icon', '.turn-changes-footer-pill', '.response-time', '.response-copy'];
    const outside = Object.fromEntries(
      names.map((name) => {
        const part = box(name);
        return [name, Math.round(Math.max(0, part.right - row.right, row.left - part.left) * 10) / 10];
      })
    );
    const time = document.querySelector('.response-time');
    return {
      width: row.width,
      outside,
      timeWhole: time.scrollWidth <= time.clientWidth,
      timeSize: getComputedStyle(time).fontSize,
    };
  });
  t.diagnostic(JSON.stringify(seen));
  assert.equal(seen.width, 310);
  assert.equal(seen.timeSize, '23.4px', 'the time is at 12px × 1.5 × 1.3');
  assert.deepEqual(
    seen.outside,
    Object.fromEntries(Object.keys(seen.outside).map((name) => [name, 0])),
    'no part reaches outside the row'
  );
  assert.equal(seen.timeWhole, true, 'the time keeps its width');
});

test('a waiting message’s ✕ and “Send now” keep a sent message’s measure: icon gap, distance to the text, its end, text size', async (t) => {
  const css = await appStyles();
  const browser = await launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  const measure = () =>
    page.evaluate(async () => {
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
      const round = (value) => Math.round(value * 10) / 10;
      const middle = (rect) => rect.left + rect.width / 2;
      const glyph = (button) => button.querySelector('svg').getBoundingClientRect();
      const sent = document.getElementById('prompt');
      const waiting = document.getElementById('steered');
      const sentIcons = [...sent.querySelectorAll('.message-user-actions .message-actions')].map(glyph);
      const time = sent.querySelector('.message-time');
      const copy = glyph(waiting.querySelector('.message-user-actions .message-actions'));
      const cancel = glyph(waiting.querySelector('.message-steer-cancel'));
      const action = waiting.querySelector('.message-steer-action');
      const text = document.createRange();
      text.selectNodeContents(action);
      const end = (row, rect) => round(row.querySelector('.message-body').getBoundingClientRect().right - rect.right);
      return {
        sentApart: round(middle(sentIcons[1]) - middle(sentIcons[0])),
        waitingApart: round(middle(cancel) - middle(copy)),
        sentTextFromGlyph: round(time.getBoundingClientRect().left - sentIcons.at(-1).right),
        waitingTextFromGlyph: round(text.getBoundingClientRect().left - cancel.right),
        sentTextEnd: end(sent, time.getBoundingClientRect()),
        waitingTextEnd: end(waiting, text.getBoundingClientRect()),
        sentSize: getComputedStyle(time).fontSize,
        waitingSize: getComputedStyle(action).fontSize,
      };
    });
  const same = (seen, where) => {
    assert.equal(seen.waitingApart, seen.sentApart, `${where}: the ✕ sits from the copy icon as the undo does`);
    assert.equal(seen.waitingTextFromGlyph, seen.sentTextFromGlyph, `${where}: “Send now” starts where the time would`);
    assert.equal(seen.waitingTextEnd, seen.sentTextEnd, `${where}: “Send now” ends on the bubble’s edge as the time does`);
    assert.equal(seen.waitingSize, seen.sentSize, `${where}: “Send now” is the time’s size`);
  };

  await page.setViewport({ width: PHONE_WIDTH + 24, height: 700, hasTouch: true });
  await page.setContent(
    `<!doctype html><html data-mixdog-theme="dark" data-mixdog-mobile-tabs="true"><body>
      <section class="conversation transcript" style="width:${PHONE_WIDTH}px">${await rowsMarkup(true)}</section>
    </body></html>`
  );
  await page.addStyleTag({ content: css });
  const phone = await measure();
  t.diagnostic(`phone ${JSON.stringify(phone)}`);
  same(phone, 'phone');
  assert.equal(phone.sentApart, 30, 'phone icons take the 28px tier');

  await page.setViewport({ width: 900, height: 700 });
  if (!(await page.evaluate(() => matchMedia('(hover: hover) and (pointer: fine)').matches))) {
    t.diagnostic('no hover-capable pointer on this runner: the desktop measure not checked');
    return;
  }
  await page.setContent(
    `<!doctype html><html data-mixdog-theme="dark"><body>
      <section class="conversation transcript" style="width:800px">${await rowsMarkup(false)}</section>
    </body></html>`
  );
  await page.addStyleTag({ content: css });
  // The icons show under the pointer; each row is measured hovered.
  await page.hover('#prompt .message-body');
  const sentDesk = await measure();
  await page.hover('#steered .message-body');
  const waitingDesk = await measure();
  const desktop = { ...waitingDesk, sentApart: sentDesk.sentApart, sentTextFromGlyph: sentDesk.sentTextFromGlyph };
  t.diagnostic(`desktop ${JSON.stringify(desktop)}`);
  same(desktop, 'desktop');
  assert.equal(desktop.sentApart, 26, 'desktop icons keep 24px');
});
