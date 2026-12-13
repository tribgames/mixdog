import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';
import React, { act } from 'react';
import { launchPuppeteerBrowser } from '../../../../src/runtime/shared/browser-launch.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

const { restore: restoreBootstrapDom } = installTestDom(null);
after(restoreBootstrapDom);
const { ComposerQueueTray } = await import('./composer-queue-tray.tsx');
const { SteerContext } = await import('./steer-actions.ts');

const held = (id) => ({
  kind: 'user',
  id,
  text: `message ${id} that runs once this turn ends`,
  steer: 'held',
  queueEntry: { id, text: `message ${id}`, priority: 'later' },
});
const steer = { actions: { edit() {}, sendNow() {}, cancel() {} } };

/** The tray as the component renders it, `count` held messages, the list opened when there are several. */
async function trayMarkup(t, count, phone) {
  const { document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Element', 'Node', 'MouseEvent', 'Event'],
    rootId: 'root',
  });
  if (phone) document.documentElement.setAttribute('data-mixdog-mobile-tabs', '');
  const items = Array.from({ length: count }, (_, index) => held(`h${index + 1}`));
  await act(async () =>
    root.render(
      React.createElement(SteerContext.Provider, { value: steer }, React.createElement(ComposerQueueTray, { items }))
    )
  );
  const more = document.querySelector('.composer-queue-more');
  if (more) await act(async () => more.dispatchEvent(new MouseEvent('click', { bubbles: true })));
  assert.equal(document.querySelectorAll('.composer-queue-row').length, count);
  return document.getElementById('root').innerHTML;
}

const composer = (card) => `<form class="composer"${card ? ' data-card=""' : ''}>
  <div class="composer-input-row"><div class="composer-text-field"><textarea placeholder="Ask anything"></textarea></div></div>
  <div class="composer-footer">
    <button type="button" class="composer-tool">+</button>
    <span class="composer-primary-actions"><button type="button" class="send-button">■</button></span>
  </div>
</form>`;

test('every held message’s text and actions stand whole above the prompt card, one-line or card, one row or several, PC and phone', async (t) => {
  const styles = await build({
    stdin: {
      resolveDir: fileURLToPath(new URL('.', import.meta.url)),
      loader: 'css',
      contents:
        '@import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css"; @import "./agent-chat.css"; @import "./desktop/composer-queue.css";',
    },
    outfile: 'queue-tray.css',
    bundle: true,
    write: false,
    loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' },
  });
  const browser = await launchPuppeteerBrowser(puppeteer, {
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();

  const buried = [];
  for (const phone of [false, true]) {
    await page.setViewport({ width: phone ? 412 : 900, height: 700 });
    for (const count of [1, 3]) {
      const tray = await trayMarkup(t, count, phone);
      for (const card of [false, true]) {
        await page.setContent(`<!doctype html><html${phone ? ' data-mixdog-mobile-tabs=""' : ''}><body style="margin:0">
          <div class="conversation" style="height:100vh;display:flex;flex-direction:column;justify-content:flex-end">
            <div class="composer-region">${tray}${composer(card)}</div>
          </div></body></html>`);
        await page.addStyleTag({ content: styles.outputFiles[0].text });
        const rows = await page.evaluate(() => {
          const top = document.querySelector('form.composer').getBoundingClientRect().top;
          return [...document.querySelectorAll('.composer-queue-row')].map((row) =>
            [...row.querySelectorAll('.composer-queue-body, button')].map((part) => ({
              part: part.className,
              overlap: part.getBoundingClientRect().bottom - top,
            }))
          );
        });
        assert.equal(rows.length, count);
        rows.forEach((parts, index) => {
          for (const { part, overlap } of parts) {
            if (overlap > 0) {
              buried.push(
                `${phone ? 'phone' : 'PC'} ${card ? 'card' : 'one-line'} ${count} held, row ${index + 1} ${part}: ${overlap}px under the card`
              );
            }
          }
        });
      }
    }
  }
  assert.deepEqual(buried, [], 'no held message’s text or action is covered by the prompt card');
});
