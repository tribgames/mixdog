import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from 'esbuild';
import puppeteer from 'puppeteer-core';
import { launchPuppeteerBrowser } from '../../../../src/runtime/shared/browser-launch.mjs';

// Real CSS, the pill as SendWayPill renders it inside the composer footer.
const ARROW =
  '<svg class="lucide" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor"><path d="M12 19V5M5 12l7-7 7 7"/></svg>';
const CHEVRON =
  '<svg class="lucide" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor"><path d="m6 9 6 6 6-6"/></svg>';

test('the send-way pill lights only the half under the pointer, keeps the chevron half pressed while its menu is open, and takes a press past its end', async (t) => {
  const styles = await build({
    stdin: {
      resolveDir: fileURLToPath(new URL('.', import.meta.url)),
      loader: 'css',
      contents:
        '@import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css"; @import "./agent-chat.css"; @import "./desktop/composer-queue.css";',
    },
    outfile: 'send-way.css',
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
  await page.setViewport({ width: 480, height: 200 });
  await page.setContent(`<!doctype html><html><body style="margin:0;padding:80px 40px">
    <form class="composer">
      <div class="composer-input-row"><div class="composer-text-field"><textarea>Also add the new flag</textarea></div></div>
      <div class="composer-footer">
      <span class="composer-primary-actions">
        <span class="send-way" data-way="now">
          <button type="submit" class="send-button" aria-label="Insert now">${ARROW}</button>
          <button type="button" class="send-way-more" aria-haspopup="menu" aria-expanded="false" aria-label="How to send">${CHEVRON}</button>
        </span>
      </span>
    </div></form></body></html>`);
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  const plates = () =>
    page.evaluate(() => {
      const plate = (selector) => getComputedStyle(document.querySelector(selector), '::before').backgroundColor;
      return { disc: plate('.send-button'), chevron: plate('.send-way-more') };
    });
  const unlit = 'rgba(0, 0, 0, 0)';

  await page.mouse.move(0, 0);
  assert.deepEqual(await plates(), { disc: unlit, chevron: unlit }, 'at rest neither half is lit');
  await page.hover('.send-button');
  let lit = await plates();
  assert.notEqual(lit.disc, unlit, 'the disc lights under the pointer');
  assert.equal(lit.chevron, unlit, 'the chevron half stays dark');
  await page.hover('.send-way-more');
  lit = await plates();
  assert.equal(lit.disc, unlit);
  assert.notEqual(lit.chevron, unlit, 'the chevron half lights under the pointer');
  const hovered = lit.chevron;

  await page.evaluate(() => document.querySelector('.send-way-more').setAttribute('aria-expanded', 'true'));
  await page.mouse.move(0, 0);
  lit = await plates();
  assert.equal(lit.disc, unlit, 'the disc is not pressed with the menu');
  assert.notEqual(lit.chevron, unlit, 'the chevron half stays pressed while its menu is open');
  assert.notEqual(lit.chevron, hovered, 'pressed reads deeper than hover');

  const balance = await page.evaluate(() => {
    const pill = document.querySelector('.send-way').getBoundingClientRect();
    const arrow = document.querySelector('.send-button path').getBoundingClientRect();
    const chevron = document.querySelector('.send-way-more path').getBoundingClientRect();
    return { left: arrow.left - pill.left, right: pill.right - chevron.right, gap: chevron.left - arrow.right };
  });
  assert.ok(
    Math.abs(balance.left - balance.right) <= 0.5,
    `the chevron stands as far from the right end as the arrow from the left (${balance.left} / ${balance.right})`
  );
  assert.ok(balance.gap <= 14.5, `arrow and chevron stay close (${balance.gap}px apart)`);

  const reach = await page.evaluate(() => {
    const pill = document.querySelector('.send-way').getBoundingClientRect();
    const card = document.querySelector('form.composer').getBoundingClientRect();
    const y = pill.top + pill.height / 2;
    const hit = (x, at) => document.elementFromPoint(x, at)?.closest('button')?.className ?? null;
    return {
      pastEnd: hit(pill.right + 6, y),
      above: hit(pill.right - 4, pill.top - 6),
      cardRightEdge: hit(card.right - 0.5, y),
      pastCardRight: hit(card.right + 0.5, y),
      cardBottomEdge: hit(pill.right - 4, card.bottom - 0.5),
      pastCardBottom: hit(pill.right - 4, card.bottom + 0.5),
    };
  });
  assert.deepEqual(
    reach,
    {
      pastEnd: 'send-way-more',
      above: 'send-way-more',
      cardRightEdge: 'send-way-more',
      pastCardRight: null,
      cardBottomEdge: 'send-way-more',
      pastCardBottom: null,
    },
    'the chevron takes presses just off the pill, up to the composer card’s edge and not past it'
  );

  // Phone: 44px touch targets around 36px paint.
  await page.evaluate(() => document.documentElement.setAttribute('data-mixdog-mobile-tabs', ''));
  await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
  const phone = await page.evaluate(() => {
    const disc = document.querySelector('.send-way .send-button');
    const more = document.querySelector('.send-way-more');
    const discBox = disc.getBoundingClientRect();
    const moreBox = more.getBoundingClientRect();
    // The visible seam between the halves: where the disc's paint (its content box) ends.
    const boundary = discBox.right - parseFloat(getComputedStyle(disc).paddingRight);
    const y = discBox.top + discBox.height / 2;
    const hit = (x) => document.elementFromPoint(x, y)?.closest('button')?.className ?? null;
    return {
      justLeft: hit(boundary - 1),
      justRight: hit(boundary + 1),
      chevronTarget: [Math.round(moreBox.left - boundary), moreBox.width, moreBox.height],
    };
  });
  assert.deepEqual(
    phone,
    { justLeft: 'send-button', justRight: 'send-way-more', chevronTarget: [0, 44, 44] },
    'on the phone a tap on the visible chevron half opens the menu, never sends; its target is 44px from that seam'
  );
});
