import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { createServer } from 'node:http';
import test from 'node:test';
import createDOMPurify from 'dompurify';
import { JSDOM } from 'jsdom';
import { freshPage } from './test-support/shared-chrome.mjs';
import {
  buildInlineDocument,
  INLINE_FRAME_SANDBOX,
  renderInlineContent,
  useInlinePurifier,
} from './visualize-inline.ts';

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

test('an inline picture animates while shown; kept, it costs the window no frame', async (t) => {
  useInlinePurifier(createDOMPurify(new JSDOM('').window));
  const theme = { scheme: 'dark', background: '#111', text: '#eee', muted: '#999', border: '#333', accent: '#58a6ff' };
  const source =
    '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><style>@keyframes flow{to{stroke-dashoffset:-20}}path{stroke:red;stroke-dasharray:5;animation:flow 1s linear infinite}</style><path d="M0 50H100"/></svg>';
  const rendered = await renderInlineContent({ kind: 'svg', source }, theme);
  assert.ok(rendered.ok && rendered.html.includes('infinite'), 'the animation outlives the sanitizer');
  const page = await freshPage(t);
  await page.setViewport({ width: 900, height: 700 });
  const css = await readFile(new URL('./visualize.css', import.meta.url), 'utf8');
  await page.setContent(
    `<style>${css}</style><section class="visualize-pane" style="height:600px"><div class="visualize-bodies"><div class="visualize-body"></div>
      <div class="visualize-body" id="inline"><div class="visualize-pane-cell"><div class="visualize-pane-content"><div class="visualize-zoom-layer"></div></div></div></div></div></section>`
  );
  await page.evaluate(
    (sandbox, doc) =>
      new Promise((resolve) => {
        const frame = document.createElement('iframe');
        frame.setAttribute('sandbox', sandbox);
        frame.dataset.visualizeInline = 'svg';
        frame.onload = () => resolve();
        frame.srcdoc = doc;
        document.querySelector('.visualize-zoom-layer').append(frame);
      }),
    INLINE_FRAME_SANDBOX,
    buildInlineDocument(rendered.html, theme)
  );
  /** The window's main-thread frames in half a second, a few frames after the body became `kept`. */
  const mainFrames = async (kept) => {
    await page.evaluate(async (kept) => {
      const body = document.getElementById('inline');
      if (kept === null) body.removeAttribute('data-kept');
      else body.setAttribute('data-kept', kept);
      for (let frame = 0; frame < 5; frame += 1) await new Promise(requestAnimationFrame);
    }, kept);
    await page.tracing.start({ categories: ['cc'] });
    await new Promise((resolve) => setTimeout(resolve, 500));
    const { traceEvents } = JSON.parse(new TextDecoder().decode(await page.tracing.stop()));
    return traceEvents.filter(({ name, ph }) => name === 'ProxyMain::BeginMainFrame' && (ph === 'X' || ph === 'B'))
      .length;
  };
  const frames = {
    shown: await mainFrames(null),
    kept: await mainFrames(''),
    resting: await mainFrames('resting'),
    shownAgain: await mainFrames(null),
  };
  t.diagnostic(`main frames in 0.5 s: ${JSON.stringify(frames)}`);
  assert.ok(frames.shown > 10 && frames.shownAgain > 10, `it animates while shown: ${JSON.stringify(frames)}`);
  assert.ok(frames.kept <= 2 && frames.resting <= 2, `unseen, it asks for no frame: ${JSON.stringify(frames)}`);
});
