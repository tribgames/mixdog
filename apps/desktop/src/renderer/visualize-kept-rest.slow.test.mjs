import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import test from 'node:test';
import { freshPage } from './test-support/shared-chrome.mjs';

const PAGE = `<!doctype html><script>
  let frames = 0;
  (function run() { frames += 1; requestAnimationFrame(run); })();
  addEventListener('message', ({ source, origin }) => source.postMessage({ page: location.pathname, frames }, '*'));
</script>`;

test('a kept page at rest runs no animation frame; kept but not at rest, or shown, it does', async (t) => {
  const server = createServer((_, response) => response.setHeader('content-type', 'text/html').end(PAGE));
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  t.after(() => server.close());
  const origin = `http://127.0.0.1:${server.address().port}`;
  const page = await freshPage(t);
  await page.setViewport({ width: 900, height: 700 });
  const css = await readFile(new URL('./visualize.css', import.meta.url), 'utf8');
  const body = (id, attributes) =>
    `<div class="visualize-body" ${attributes}><div class="visualize-pane-cell"><div class="visualize-pane-content"><iframe src="${origin}/${id}"></iframe></div></div></div>`;
  // A short pane under a tall header: its body lies out of the clip even so.
  await page.setContent(
    `<style>${css}</style><div style="display:flex;height:600px"><section class="visualize-pane"><header style="flex:0 0 400px"></header>
      <div class="visualize-bodies">${body('shown', '')}${body('kept', 'data-kept=""')}</div></section></div>`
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
                  resolve(data.frames);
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
      return { shown: to[0] - from[0], kept: to[1] - from[1] };
    });
  const keep = (value) =>
    page.evaluate((value) => document.querySelector('[data-kept]').setAttribute('data-kept', value), value);

  const kept = await counts();
  assert.ok(kept.shown > 10 && kept.kept > 10, `both run: ${JSON.stringify(kept)}`);
  await keep('resting');
  const resting = await counts();
  assert.ok(resting.shown > 10, `the shown page runs on: ${JSON.stringify(resting)}`);
  assert.equal(resting.kept, 0);
  await keep('');
  const awake = await counts();
  assert.ok(awake.kept > 10, `it goes on once it wakes: ${JSON.stringify(awake)}`);
});
