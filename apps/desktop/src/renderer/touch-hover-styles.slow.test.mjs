// A PC with both a mouse and a touch screen, by real input: the browser itself decides what a tap leaves hovered.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { appStyles } from './test-support/app-styles.mjs';
import { build } from './test-support/cached-build.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

const HTML = `<!doctype html><html data-mixdog-theme="basic"><head><style>#away { position: fixed; right: 0; bottom: 0 }
  * { transition: none !important; animation: none !important }</style></head>
  <body><button id="plain" class="icon-button" type="button">x</button>
  <div class="transcript-artifact-media" style="position:relative;width:300px;height:200px">
    <div class="transcript-artifact-actions"><button class="icon-button" type="button">open</button></div></div>
  <div class="message user"><div class="message-steer"><button class="message-steer-cancel" type="button">x</button></div></div>
  <button id="primary" class="composer-island-button composer-island-button-primary" type="button">Allow</button>
  <div class="slash-palette skill-mention-palette" style="position:fixed;inset:300px auto auto 400px;visibility:visible">
    <p class="mx-empty-state"><span>None. <button id="link" class="skill-mention-settings" type="button">Settings</button></span></p></div>
  <div id="away" style="width:40px;height:40px"></div></body></html>`;

test('on a PC with a mouse, a finger paints what it presses for as long as it does and gets the controls a tablet shows; the mouse then has its own again', async (t) => {
  const page = await freshPage(t);
  await page.setViewport({ width: 1280, height: 800 });
  await page.setContent(HTML);
  await page.addStyleTag({ content: await appStyles() });
  const script = await build({
    stdin: {
      resolveDir: fileURLToPath(new URL('.', import.meta.url)),
      contents: `import { installTouchGestures } from './touch-gestures.ts'; installTouchGestures();`,
    },
    bundle: true,
    write: false,
    format: 'iife',
  });
  await page.addScriptTag({ content: script.outputFiles[0].text });
  const cdp = await page.createCDPSession();
  const look = () =>
    page.evaluate(() => {
      const plain = document.getElementById('plain');
      return {
        mouse: matchMedia('(hover: hover)').matches,
        hovered: plain.matches(':hover'),
        plate: getComputedStyle(plain).backgroundColor,
        actions: getComputedStyle(document.querySelector('.transcript-artifact-actions')).opacity,
        cancel: getComputedStyle(document.querySelector('.message-steer-cancel')).opacity,
      };
    });
  const middleOf = (selector) =>
    page.$eval(selector, (element) => {
      const box = element.getBoundingClientRect();
      return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
    });
  /** A finger's tap, and the plate and ink of what it presses while it does. */
  const tap = async (place) => {
    await page.evaluate(() => {
      // Chrome keeps a tap's press for a moment after its click.
      window.tapped = new Promise((resolve) =>
        document.addEventListener(
          'click',
          ({ target }) => {
            const { backgroundColor, color } = getComputedStyle(target);
            resolve([target.matches(':active') && target.id, backgroundColor, color]);
          },
          { once: true }
        )
      );
    });
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchStart', touchPoints: [place] });
    await cdp.send('Input.dispatchTouchEvent', { type: 'touchEnd', touchPoints: [] });
    return page.evaluate(() => window.tapped);
  };
  const middle = await middleOf('#plain');
  const rest = await look();
  assert.deepEqual([rest.mouse, rest.hovered, rest.actions, rest.cancel], [true, false, '0', '0']);

  const [, pressed] = await tap(middle);
  await page.waitForFunction(() => !document.getElementById('plain').matches(':active'));
  assert.deepEqual(await look(), { mouse: true, hovered: true, plate: rest.plate, actions: '1', cancel: '1' });

  await page.mouse.move(middle.x + 1, middle.y);
  const pointed = await look();
  assert.equal(pointed.hovered, true);
  assert.notEqual(pointed.plate, rest.plate, 'the mouse has its hover style');
  assert.equal(pressed, pointed.plate, 'which the finger had while it pressed');
  assert.deepEqual([pointed.actions, pointed.cancel], ['0', '0'], 'and what only a finger is shown hides again');

  await page.mouse.move(1260, 780);
  assert.deepEqual(await look(), rest);

  for (const selector of ['#primary', '#link']) {
    const own = await page.$eval(selector, (element) => {
      const { backgroundColor, color } = getComputedStyle(element);
      return [backgroundColor, color];
    });
    const place = await middleOf(selector);
    assert.equal(await page.evaluate(({ x, y }) => `#${document.elementFromPoint(x, y).id}`, place), selector);
    assert.deepEqual(await tap(place), [selector.slice(1), ...own], `${selector} keeps its own look under a press`);
    // The end of one tap's press would end the next one's.
    await page.waitForFunction(() => !document.querySelector('button:active'));
  }
});
