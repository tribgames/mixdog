// What a drag carries (drag-lift.ts): a picture of the held item that nothing can reach, moved once per frame and gone
// with every way a drag ends.
import assert from 'node:assert/strict';
import test from 'node:test';
import { liftItem, liftNativeDrag } from './drag-lift.ts';
import { manualFrames } from './test-support/manual-frames.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

const GIF = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7';
const ROWS = `<ul id="list" class="list"><li id="row" class="row">
  <input type="radio" name="pick" id="one" checked><button id="open">Open</button>
  <video src="clip.webm" autoplay></video><iframe src="page.html"></iframe><canvas></canvas>
  <img src="${GIF}"><img src="icon.png">
</li><li id="next" class="row">Next</li></ul>`;

function mount(t, { height = 40 } = {}) {
  const frames = manualFrames();
  const { document, window } = installTestDom(t, {
    html: `<!doctype html><html><body>${ROWS}</body></html>`,
    globals: frames.globals,
  });
  window.HTMLCanvasElement.prototype.getContext = () => ({ drawImage() {} });
  const row = document.getElementById('row');
  row.getBoundingClientRect = () => ({ left: 20, top: 100, width: 200, height, right: 220, bottom: 100 + height });
  const images = [];
  const event = (type, x = 0, y = 0) =>
    Object.assign(new window.Event(type, { bubbles: true, cancelable: true }), {
      clientX: x,
      clientY: y,
      dataTransfer: { setDragImage: (...image) => images.push(image) },
    });
  return {
    document,
    window,
    frames,
    row,
    images,
    event,
    /** Starts a native drag of the row, held 30px into it and 10px down. */
    lift() {
      const start = event('dragstart', 50, 110);
      row.addEventListener('dragstart', () => liftNativeDrag(start, row), { once: true });
      row.dispatchEvent(start);
      return start;
    },
    layers: () => [...document.querySelectorAll('.drag-lift')],
    card: () => document.querySelector('.drag-lift-card'),
    clean: () => document.querySelector('.drag-lift, [data-lifted]') === null,
  };
}

test('the lifted copy is only a picture, and the item stays what it was', (t) => {
  const page = mount(t);
  page.lift();
  const [layer] = page.layers();
  assert.equal(layer.hasAttribute('inert'), true);
  assert.equal(layer.getAttribute('aria-hidden'), 'true');
  assert.equal(layer.querySelectorAll('[id], [name]').length, 0);
  assert.equal(layer.querySelectorAll('video, iframe').length, 0);
  assert.equal(layer.querySelectorAll('canvas').length, 4, 'the video, the page, the canvas and the moving image');
  assert.deepEqual(
    [...layer.querySelectorAll('img')].map((image) => image.getAttribute('src')),
    ['icon.png']
  );
  assert.equal(page.document.getElementById('one').checked, true, 'the choice stays with the item');
  assert.equal(page.row.querySelectorAll('video, iframe, canvas, img').length, 5);
  assert.equal(page.row.hasAttribute('data-lifted'), true);
  assert.deepEqual(
    page.images.map(([image, x, y]) => [image.src, x, y]),
    [[GIF, 0, 0]],
    'the browser draws nothing of its own'
  );
  assert.equal(layer.querySelector('.list > .row.drag-lift-item') === null, false, 'dressed as in its list');
  page.row.dispatchEvent(page.event('dragend'));
});

test('the item is copied once; a move only shifts the card, once per frame, from where it was grabbed', (t) => {
  const page = mount(t);
  const { prototype } = page.window.Node;
  const clone = prototype.cloneNode;
  let clones = 0;
  prototype.cloneNode = function counted(...args) {
    clones += 1;
    return clone.apply(this, args);
  };
  page.lift();
  const [layer] = page.layers();
  const { card } = page;
  const atStart = [clones, layer.innerHTML.length];
  assert.equal(card().style.transform, 'translate(20px, 100px)');
  for (const x of [60, 70, 80]) page.document.body.dispatchEvent(page.event('dragover', x, 150));
  assert.equal(card().style.transform, 'translate(20px, 100px)', 'not before the frame');
  assert.equal(page.frames.run(), 1);
  assert.equal(card().style.transform, 'translate(50px, 140px)');
  assert.deepEqual([clones, layer.innerHTML.length], atStart);
  // Chromium sends a stray (0, 0) while crossing nested targets.
  page.document.body.dispatchEvent(page.event('dragover'));
  assert.equal(page.frames.run(), 0);
  page.row.dispatchEvent(page.event('dragend'));
});

test('a tall item shows 240px, and the pointer stays on what is shown', (t) => {
  const page = mount(t, { height: 600 });
  const held = liftItem(page.row, { clientX: 50, clientY: 500 });
  assert.equal(page.card().style.height, '240px');
  assert.equal(page.card().dataset.cut, '');
  assert.equal(page.card().style.transform, 'translate(20px, 260px)');
  held.end();
});

test('the card goes with the drag: its end, a drop, its item leaving the page, the next drag', async (t) => {
  const page = mount(t);
  const { document, window, row, event } = page;
  for (const [how, end] of [
    ['a drag that ends anywhere', () => row.dispatchEvent(event('dragend'))],
    ['a drop, on a target that keeps the event', () => document.getElementById('next').dispatchEvent(event('drop'))],
  ]) {
    page.lift();
    document.getElementById('next').ondrop = (drop) => drop.stopPropagation();
    assert.equal(page.layers().length, 1);
    end();
    assert.equal(page.clean(), true, how);
  }

  page.lift();
  const second = document.getElementById('next');
  const next = event('dragstart', 1, 1);
  second.addEventListener('dragstart', () => liftNativeDrag(next, second), { once: true });
  second.dispatchEvent(next);
  assert.deepEqual([page.layers().length, row.hasAttribute('data-lifted')], [1, false], 'one drag at a time');
  second.dispatchEvent(event('dragend'));
  assert.equal(page.clean(), true);

  // A session moves to another group while it streams: its row is taken away mid-drag, and no pointer event follows.
  page.lift();
  const gone = new Promise((done) => new window.MutationObserver(done).observe(document.body, { childList: true }));
  row.remove();
  await gone;
  assert.deepEqual([page.layers().length, row.hasAttribute('data-lifted')], [0, false]);
});

test('out of the window or without its focus the card is out of sight, and back with the pointer', (t) => {
  const page = mount(t);
  page.lift();
  const [layer] = page.layers();
  const seen = () => {
    page.frames.run();
    return layer.style.opacity !== '0';
  };
  const over = () => page.document.body.dispatchEvent(page.event('dragover', 60, 150));
  for (const leave of [
    () => page.document.body.dispatchEvent(page.event('dragleave')),
    () => page.window.dispatchEvent(new page.window.Event('blur')),
  ]) {
    over();
    assert.equal(seen(), true);
    leave();
    assert.equal(seen(), false);
  }
  const inside = Object.assign(page.event('dragleave'), { relatedTarget: page.document.body });
  over();
  page.row.dispatchEvent(inside);
  assert.equal(seen(), true, 'from one element to the next');
  page.row.dispatchEvent(page.event('dragend'));
  assert.equal(page.clean(), true);
});

// A sidebar row starts its list's own reorder and a pane drag from one dragstart.
test('one drag start lifts once, and what has no one picture is a card with its text', (t) => {
  const page = mount(t);
  const start = page.lift();
  liftNativeDrag(start, 'the pane');
  assert.equal(page.images.length, 1);
  assert.equal(page.card().querySelector('.drag-lift-item') === null, false);
  page.row.dispatchEvent(page.event('dragend'));

  const held = liftItem('3 items', { clientX: 50, clientY: 110 });
  assert.equal(page.card().textContent, '3 items');
  assert.equal(page.card().style.transform, 'translate(60px, 120px)');
  assert.equal(page.document.querySelector('[data-lifted]') === null, true);
  held.end();
  assert.equal(page.clean(), true);
});
