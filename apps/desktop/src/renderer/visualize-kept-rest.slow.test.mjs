import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import test from 'node:test';
import puppeteer from 'puppeteer-core';
import { freshPage } from './test-support/shared-chrome.mjs';

const PAGE = `<!doctype html><script>
  let frames = 0;
  let ticks = 0;
  setInterval(() => { ticks += 1; }, 16);
  (function run() { frames += 1; requestAnimationFrame(run); })();
  addEventListener('message', ({ source, origin }) => source.postMessage({ page: location.pathname, frames, ticks }, '*'));
</script>`;

test('a kept page at rest, wherever in its split, runs no animation frame and hardly a timer; kept but not at rest, or shown, it does', async (t) => {
  const server = createServer((_, response) => response.setHeader('content-type', 'text/html').end(PAGE));
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  t.after(() => server.close());
  const origin = `http://127.0.0.1:${server.address().port}`;
  // Puppeteer turns off what a browser does by itself to a timer nobody sees.
  const page = await freshPage(t, {
    launch: (options) => puppeteer.launch({ ...options, ignoreDefaultArgs: ['--disable-background-timer-throttling'] }),
  });
  await page.setViewport({ width: 900, height: 700 });
  const css = await readFile(new URL('./visualize.css', import.meta.url), 'utf8');
  const cell = (id) =>
    `<div class="visualize-pane-cell"><div class="visualize-pane-content"><iframe src="${origin}/${id}"></iframe></div></div>`;
  const body = (cells, attributes) => `<div class="visualize-body" ${attributes}>${cells.map(cell).join('')}</div>`;
  // A short pane under a tall header: its body lies out of the clip even so.
  await page.setContent(
    `<style>${css}</style><div style="display:flex;height:600px"><section class="visualize-pane"><header style="flex:0 0 400px"></header>
      <div class="visualize-bodies">${body(['shown'], '')}${body(['left', 'middle', 'right'], 'data-kept=""')}</div></section></div>`
  );
  const counts = () =>
    page.evaluate(async () => {
      const read = () =>
        Promise.all(
          [...document.querySelectorAll('iframe')].map(
            (frame) =>
              new Promise((resolve) => {
                const listen = ({ source, data }) => {
                  if (source !== frame.contentWindow) return;
                  removeEventListener('message', listen);
                  resolve(data);
                };
                addEventListener('message', listen);
                frame.contentWindow.postMessage('frames', '*');
              })
          )
        );
      // The frame a changed box is first laid out in still reaches the pages.
      for (let frame = 0; frame < 5; frame += 1) await new Promise(requestAnimationFrame);
      const from = await read();
      for (let frame = 0; frame < 30; frame += 1) await new Promise(requestAnimationFrame);
      const to = await read();
      const [shown, ...kept] = to.map((now, at) => now.frames - from[at].frames);
      return { shown, kept, ticks: to.slice(1).map((now, at) => now.ticks - from[at + 1].ticks) };
    });
  const keep = (value) =>
    page.evaluate((value) => {
      for (const one of document.querySelectorAll('[data-kept] > *')) one.setAttribute('data-unseen', value);
    }, value);
  const all = (counted, holds) => counted.length === 3 && counted.every(holds);
  const runs = (count) => count > 10;

  const kept = await counts();
  assert.ok(runs(kept.shown) && all(kept.kept, runs), `both run: ${JSON.stringify(kept)}`);
  await keep('resting');
  const resting = await counts();
  assert.ok(resting.shown > 10, `the shown page runs on: ${JSON.stringify(resting)}`);
  assert.deepEqual(resting.kept, [0, 0, 0]);
  // The browser wakes the timers of a frame of another origin once a second out of the clip.
  assert.ok(
    all(kept.ticks, runs) && all(resting.ticks, (count) => count < 5),
    `${JSON.stringify(kept)}, at rest ${JSON.stringify(resting)}`
  );
  await keep('');
  const awake = await counts();
  assert.ok(all(awake.kept, runs), `it goes on once it wakes: ${JSON.stringify(awake)}`);
});
