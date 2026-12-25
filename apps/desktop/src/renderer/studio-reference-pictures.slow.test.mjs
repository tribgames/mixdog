import assert from 'node:assert/strict';
import test from 'node:test';
import { openCore, standing } from './test-support/studio-windows.mjs';

/** Files as the user picks them: a tiny icon, a drawing on nothing in black, one in white, and bytes no window decodes. */
const PICK = async () => {
  const drawn = async (size, paint) => {
    const canvas = Object.assign(document.createElement('canvas'), { width: size, height: size });
    paint(canvas.getContext('2d'));
    return new Promise((resolve) => canvas.toBlob(resolve));
  };
  const line = (color) => (context) => {
    context.fillStyle = color;
    context.fillRect(0, 230, 512, 52);
  };
  const files = {
    'tiny.png': await drawn(16, (context) => context.fillRect(0, 0, 16, 16)),
    'black.png': await drawn(512, line('#000')),
    'white.png': await drawn(512, line('#fff')),
    'photo.heic': new Blob(['ftypheic']),
  };
  const input = document.querySelector('.studio-root input[type="file"]');
  const transfer = new DataTransfer();
  for (const [name, blob] of Object.entries(files))
    transfer.items.add(new File([blob], name, { type: name.endsWith('heic') ? 'image/heic' : 'image/png' }));
  input.files = transfer.files;
  input.dispatchEvent(new Event('change', { bubbles: true }));
};

/** The lightness (WCAG) of what the page shows in `box`, darkest and lightest. */
async function lightness(page, { x, y, width, height }) {
  const base64 = await page.screenshot({
    encoding: 'base64',
    clip: { x, y, width, height },
    // Otherwise the page is resized for the shot, which can then show a frame without the tiles.
    captureBeyondViewport: false,
  });
  return page.evaluate(async (base64) => {
    const image = await createImageBitmap(await (await fetch(`data:image/png;base64,${base64}`)).blob());
    const canvas = Object.assign(document.createElement('canvas'), { width: image.width, height: image.height });
    const context = canvas.getContext('2d');
    context.drawImage(image, 0, 0);
    const { data } = context.getImageData(0, 0, image.width, image.height);
    const linear = (value) => (value / 255 <= 0.04045 ? value / 255 / 12.92 : ((value / 255 + 0.055) / 1.055) ** 2.4);
    const all = [];
    for (let at = 0; at < data.length; at += 4)
      all.push(0.2126 * linear(data[at]) + 0.7152 * linear(data[at + 1]) + 0.0722 * linear(data[at + 2]));
    return [Math.min(...all), Math.max(...all)];
  }, base64);
}

/** Every tile at `selector` in turn: its picture's box and whether a picture or the picture icon stands there. */
const tiles = (page, selector) =>
  page.$$eval(selector, (nodes) =>
    nodes.map((node) => {
      const { x, y, width, height } = node.getBoundingClientRect();
      const image = node.querySelector('img');
      const icon = node.querySelector('.lucide-image');
      const shown = (image ?? icon).getBoundingClientRect();
      return {
        box: { x, y, width, height },
        filled: Boolean(image) && shown.width === width && shown.height === height,
        centred: Math.abs(shown.x + shown.width / 2 - x - width / 2) < 1,
        icon: Boolean(icon && !image),
      };
    })
  );

async function check(page, selector) {
  await page.waitForFunction(
    (selector) =>
      document.querySelectorAll(selector).length === 4 && document.querySelector(`${selector} .lucide-image`),
    { polling: 20 },
    selector
  );
  const [tiny, black, white, broken] = await tiles(page, selector);
  for (const tile of [tiny, black, white]) assert.ok(tile.filled, `${selector}: a picture fills its tile`);
  assert.ok(broken.icon && broken.centred, `${selector}: what cannot be shown has the picture icon in its middle`);
  for (const [tile, ink] of [
    [black, 0],
    [white, 1],
  ]) {
    const { x, y, width, height } = tile.box;
    const clear = await lightness(page, {
      x: x + width * 0.3,
      y: y + height * 0.65,
      width: width * 0.3,
      height: height * 0.2,
    });
    for (const ground of clear) {
      const ratio = (Math.max(ground, ink) + 0.05) / (Math.min(ground, ink) + 0.05);
      assert.ok(ratio >= 3, `${selector}: ink ${ink} on ${ground} is ${ratio}`);
    }
  }
  return { tiny, broken };
}

test('a reference fills its tile whatever its size, a drawing on nothing reads, a broken one shows the icon', async (t) => {
  const core = await openCore(t, { references: 20 });
  const page = await core.openWindow({ apart: true, width: 1400, height: 900 });
  await page.evaluate(() => window.showSurface({}));
  await standing(page);
  await page.evaluate(PICK);
  await check(page, '.studio-composer .studio-ref-open');
  await page.click('.pane-dock-toggle');
  const { tiny, broken } = await check(page, '.studio-ref-slots .studio-ref-open');
  const add = await page.$eval('.studio-ref-add', (slot) => slot.getBoundingClientRect().toJSON());
  for (const { box } of [tiny, broken]) assert.deepEqual([box.width, box.height], [add.width, add.height]);

  await page.evaluate(async () => {
    const { attachments } = (await window.collect()).studio;
    window.showPlaces(
      attachments.pictures.map((picture) => ({ ...picture, url: `data:${picture.mime};base64,${picture.base64}` }))
    );
    // Resting, the files used lately are dimmed.
    document.documentElement.style.setProperty('--mx-op-dim', '1');
  });
  const filled = '.studio-slot:not([data-empty]) .studio-slot-box';
  await check(page, `[data-place="rail"] ${filled}`);
  await check(page, `[data-place="composer"] ${filled}`);
  await check(page, '.studio-recent-pick');
});
