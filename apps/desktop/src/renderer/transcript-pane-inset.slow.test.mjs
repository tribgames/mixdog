import assert from 'node:assert/strict';
import test from 'node:test';
import { appStyles } from './test-support/app-styles.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

test('a narrow chat-pane inside a wide mixdog-pane keeps the 12px conversation inset', async (t) => {
  const page = await freshPage(t);
  await page.setViewport({ width: 1200, height: 800 });
  await page.setContent(`<!doctype html><html><head><style>${await appStyles()}</style></head><body></body></html>`);
  /** A chat pane `chat` px wide in a 1000px pane cell, as the app nests them: each surface's inset, and how wide its
   *  column (`--pane-column`) lays out against the surface's own width. */
  const pane = (chat) =>
    page.evaluate((chat) => {
      document.body.innerHTML = `<div class="pane-cell" style="display:block;width:1000px">
        <main class="workspace" style="display:block;width:${chat}px">
          <header class="session-header"><div data-column style="width:var(--pane-column)"></div></header>
          <section class="conversation" style="display:block"><div data-column style="width:var(--pane-column)"></div></section>
        </main></div>`;
      const surface = (selector) => {
        const node = document.querySelector(selector);
        return {
          inset: getComputedStyle(node).getPropertyValue('--pane-inset').trim(),
          column: node.querySelector('[data-column]').getBoundingClientRect().width,
          width: node.getBoundingClientRect().width,
        };
      };
      return {
        '.conversation': surface('.conversation'),
        '.workspace > .session-header': surface('.workspace > .session-header'),
      };
    }, chat);
  const [narrow, medium, wide] = [await pane(360), await pane(500), await pane(820)];
  for (const selector of ['.conversation', '.workspace > .session-header']) {
    assert.equal(narrow[selector].inset, '12px', `${selector}: 360px chat-pane inside 1000px mixdog-pane keeps 12px`);
    assert.equal(
      narrow[selector].column,
      narrow[selector].width,
      `${selector}: narrow chat-pane does not inherit wide mixdog-pane column`
    );
    assert.equal(medium[selector].inset, '20px', `${selector}: 500px chat-pane keeps 20px inset`);
    assert.equal(medium[selector].column, medium[selector].width, `${selector}: 500px chat-pane keeps 100% column`);
    assert.equal(wide[selector].inset, '24px', `${selector}: 820px chat-pane uses 24px inset`);
  }
  // 768px of text plus, on each side, the 24px inset and the composer's 16px text inset.
  assert.equal(wide['.conversation'].column, 768 + 2 * (24 + 16));
});
