// Settings → Composer shows what the composer does: the same elements in the same places, the same separators, folded and
// hidden alike at every width, each as wide and as far along as there.
import assert from 'node:assert/strict';
import test from 'node:test';
import { dockPage, show } from '../test-support/composer-dock-page.mjs';

const OWN = {
  'island-mid': [['goal', 'agents', 'line:1', 'files', 'git'], ['usage']],
  'composer-left': [['model', 'context', 'line:2', 'route']],
  'below-left': [['tokens', 'dot:1', 'speed']],
  'below-right': [['shells', 'branch']],
};

/** Narrows the preview as its handle does, and gives the conversation the same width. */
async function bothAt(page, steps) {
  const handle = '.composer-studio-handle';
  await page.focus(handle);
  await page.keyboard.press('End');
  for (let step = 0; step < steps; step += 1) await page.keyboard.press('ArrowLeft');
  const width = await page.$eval(handle, (node) => Number(node.getAttribute('aria-valuenow')));
  return page.evaluate(async (target) => {
    const beside = () =>
      document.getElementById('root').offsetWidth - document.querySelector('#root form.composer').offsetWidth;
    // Never narrower on the way: what folds unfolds only with room to spare.
    await window.resize(target + beside());
    await window.settled();
    const sides = {};
    for (const side of ['root', 'studio']) {
      const root = document.getElementById(side);
      const composer = root.querySelector('form.composer');
      const zoom = composer.currentCSSZoom;
      const { left, bottom, width: whole } = composer.getBoundingClientRect();
      const zones = {};
      const boxes = {};
      const rows = {};
      for (const [zone, places] of Object.entries(window.read(root))) {
        // The field of the preview has its row even while the layout puts nothing there.
        if (!Object.keys(places).length) continue;
        const node = root.querySelector(`[data-zone="${zone}"]`);
        const hidden = [...node.querySelectorAll('.composer-item[data-folded]')].map((item) => item.dataset.item);
        zones[zone] = { places, step: window.stepOf(zone, root), hidden };
        for (const item of node.querySelectorAll('.composer-item > *, .composer-separator')) {
          if (!item.getClientRects().length || !item.checkVisibility({ visibilityProperty: true })) continue;
          const box = item.getBoundingClientRect();
          boxes[item.closest('[data-item]').dataset.item] = [(box.left - left) / zoom, box.width / zoom];
          if (zone === 'below') rows[item.closest('[data-item]').dataset.item] = (box.top - bottom) / zoom;
        }
      }
      sides[side] = { width: Math.round(whole / zoom), zones, boxes, rows };
    }
    return sides;
  }, width);
}

for (const [name, scene] of [
  ['the default', {}],
  ['an arrangement of one’s own', { places: OWN }],
  [
    'an island with a crowded side',
    {
      places: {
        'island-start': [['goal'], ['agents', 'usage']],
        'island-mid': [['files', 'git']],
        'island-end': [['branch']],
        'below-left': [['tokens', 'shells']],
      },
    },
  ],
  ['a new task', { draft: true, workflows: 2 }],
  [
    'a new task with its pickers in the island',
    {
      draft: true,
      workflows: 2,
      places: { 'island-start': [['project', 'route', 'branch']], 'island-end': [['model']] },
    },
  ],
  ['a new task in two rows', { draft: true, preset: 'two' }],
  [
    'a new task with its model among the pickers',
    { draft: true, places: { 'below-left': [['project', 'route', 'branch', 'model', 'context']] } },
  ],
  ['a new task whose layout holds no picker', { draft: true, places: { 'below-right': [['model', 'context']] } }],
]) {
  test(`${name}: the preview is the composer at every width`, async (t) => {
    const page = await dockPage(t);
    await show(page, { todo: true, studio: true, ...scene });
    if (scene.draft) await page.click('.composer-studio-stage .skin-seg button:nth-child(2)');
    const seen = new Set();
    for (const steps of [0, 3, 6, 9, 12, 15, 18, 19]) {
      const { root, studio } = await bothAt(page, steps);
      assert.equal(root.width, studio.width);
      assert.deepEqual(studio.zones, root.zones, `${root.width}px`);
      assert.deepEqual(Object.keys(studio.boxes), Object.keys(root.boxes), `px`);
      for (const [id, [left, width]] of Object.entries(root.boxes)) {
        const [previewLeft, previewWidth] = studio.boxes[id];
        const off = Math.max(Math.abs(left - previewLeft), Math.abs(width - previewWidth));
        assert.ok(off < 2, `${root.width}px, ${id}: ${studio.boxes[id]} for ${root.boxes[id]}`);
        if (id in root.rows) assert.ok(Math.abs(root.rows[id] - studio.rows[id]) < 2, `${root.width}px, row of ${id}`);
      }
      for (const { step, hidden } of Object.values(root.zones)) seen.add(step).add(hidden.length > 0);
    }
    if (!scene.draft) assert.ok(seen.has(0) && seen.has(3) && seen.has(true), `folded and hidden: ${[...seen]}`);
  });
}

/** The page with all of the settings in sight, under the pointer. */
async function handPage(t) {
  const page = await dockPage(t);
  await page.setViewport({ width: 1200, height: 1500 });
  await page.addStyleTag({ content: '* { transition: none !important; }' });
  return page;
}

/** Takes hold of an element of the page, wherever it stands. */
async function lift(page, id) {
  const [x, y] = await page.$eval(
    `[data-studio-id="${id}"] > .composer-studio-face, button[data-studio-id="${id}"]`,
    (node) => {
      const { left, top, width, height } = node.getBoundingClientRect();
      return [left + width / 2, top + height / 2];
    }
  );
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x + 6, y);
}

/** Moves what is held over a place, and tells what the preview then shows wrong: what lies outside its place, its zone
 *  or the next place, and a place that wears another mark than its own. */
async function hover(page, place) {
  const at = await page.evaluate((name) => {
    const zone = document.querySelector(`#studio [data-zone="${name.split('-')[0]}"]`).getBoundingClientRect();
    const { left, width } = document.querySelector(`#studio [data-place="${name}"]`).getBoundingClientRect();
    const edge = /left|start/.test(name) ? zone.left + 20 : zone.right - 20;
    return [width ? left + width / 2 : edge, zone.top + zone.height / 2];
  }, place);
  await page.mouse.move(...at);
  return page.evaluate(async (name) => {
    for (const _ of [1, 2]) await new Promise(requestAnimationFrame);
    const board = document.querySelector('.composer-studio-board');
    const wrong = board.dataset.over === name ? [] : [`over ${board.dataset.over}`];
    const boxed = (nodes) =>
      [...nodes].map((node) => [node, node.getBoundingClientRect()]).filter(([, box]) => box.width > 0);
    const ringOf = (node) => window.getComputedStyle(node).boxShadow;
    const probe = board.appendChild(document.createElement('i'));
    probe.style.boxShadow = 'var(--studio-target-ring)';
    const target = ringOf(probe);
    probe.remove();
    if (target === 'none') wrong.push('no ring to look for');
    for (const zone of board.querySelectorAll('[data-zone]')) {
      const room = zone.getBoundingClientRect();
      const places = boxed(zone.querySelectorAll('.composer-place'));
      places.forEach(([node, box], index) => {
        const own = node.dataset.place;
        if (box.left < room.left - 1 || box.right > room.right + 1) wrong.push(`${own} leaves its zone`);
        if (index && places[index - 1][1].right > box.left + 1) wrong.push(`${own} is overlapped`);
        for (const [item, inner] of boxed(node.querySelectorAll('.composer-island-capsule, .composer-studio-item')))
          if (inner.left < box.left - 1 || inner.right > box.right + 1)
            wrong.push(`${item.dataset.studioId ?? 'a capsule'} leaves ${own}`);
        if (zone.dataset.zone !== 'composer') return;
        const field = board.querySelector('[data-studio-field]').getBoundingClientRect();
        if (box.top < field.top || box.bottom > field.bottom) wrong.push(`${own} leaves the message box`);
        if (box.width < 28 * zone.currentCSSZoom) wrong.push(`${own} is ${box.width}px wide`);
        if ((ringOf(node) === target) !== (own === name)) wrong.push(`${own} wears ${ringOf(node)}`);
      });
    }
    const slot = board.querySelector('.composer-island-capsule:has([data-held])');
    if (name.startsWith('island') && !(slot && ringOf(slot) === target)) wrong.push('the capsule wears no ring');
    const line = board.querySelector('.composer-model-line');
    if ((ringOf(line) === target) !== name.startsWith('below')) wrong.push(`the line wears ${ringOf(line)}`);
    return wrong;
  }, place);
}

const PLACES = [
  'island-start',
  'island-mid',
  'island-end',
  'composer-left',
  'composer-right',
  'below-left',
  'below-right',
];
for (const [name, scene, ids] of [
  [
    'few elements',
    { places: { 'composer-left': [['model']], 'below-right': [['context']] } },
    ['context', 'git', 'model'],
  ],
  [
    'full rows',
    {
      places: {
        'island-start': [['goal'], ['agents']],
        'island-mid': [['files', 'git'], ['pull']],
        'island-end': [['branch', 'shells']],
        'composer-left': [['model', 'context', 'usage']],
        'composer-right': [['tokens', 'dot:1', 'speed']],
        'below-left': [['time', 'cost', 'project', 'others']],
        'below-right': [['route', 'outputs']],
      },
    },
    ['usage', 'git', 'open:terminal'],
  ],
  [
    'a full row with an empty side',
    {
      places: {
        'island-mid': [['goal', 'agents', 'shells', 'files', 'git']],
        'composer-left': [['model', 'context', 'usage', 'route', 'tokens']],
      },
    },
    ['git', 'model', 'cost'],
  ],
  [
    'the pickers of a new task',
    { draft: true, workflows: 2, places: { 'composer-left': [['project', 'route', 'branch', 'model', 'context']] } },
    ['branch', 'usage'],
  ],
]) {
  test(`held over any place, ${name}: nothing leaves its row, and the place it would drop in is marked`, async (t) => {
    const page = await handPage(t);
    for (const width of [480, 900]) {
      await page.$eval('#studio', (node, px) => (node.style.width = `${px}px`), width);
      await show(page, { todo: true, studio: true, ...scene });
      if (scene.draft) await page.click('.composer-studio-stage .skin-seg button:nth-child(2)');
      for (const id of ids) {
        await lift(page, id);
        for (const place of PLACES) assert.deepEqual(await hover(page, place), [], `${width}px, ${id} over ${place}`);
        await page.keyboard.press('Escape');
        await page.mouse.up();
      }
    }
    for (const place of PLACES) {
      const [id] = ids;
      await lift(page, id);
      await hover(page, place);
      await page.mouse.up();
      const home = await page.$eval(
        `[data-zone] [data-studio-id="${id}"]`,
        (node) => node.closest('[data-place]').dataset.place
      );
      assert.equal(home, place, `${id} dropped`);
    }
  });
}

test('the card in the hand shows its element whole and in its middle', async (t) => {
  const page = await handPage(t);
  const shown = {
    'island-mid': [['goal', 'speed']],
    'composer-left': [['model', 'context']],
    'below-left': [['tokens']],
  };
  await show(page, { todo: true, studio: true, places: shown });
  for (const id of ['speed', 'model', 'context', 'tokens', 'open:terminal']) {
    await lift(page, id);
    const { cut, off } = await page.$eval('.drag-lift-card', (card) => {
      const box = card.getBoundingClientRect();
      const ink = [];
      const cut = [];
      for (const node of card.querySelectorAll('.drag-lift-item *')) {
        const words = [...node.childNodes].some((child) => child.nodeType === 3 && child.data.trim());
        if (!node.getClientRects().length || !(words || node.tagName === 'svg')) continue;
        if (node.scrollWidth > node.clientWidth + 1 && words && node.clientWidth) cut.push(node.textContent);
        const range = document.createRange();
        range.selectNodeContents(node);
        ink.push((words ? range : node).getBoundingClientRect());
      }
      const left = Math.min(...ink.map((each) => each.left)) - box.left;
      const right = box.right - Math.max(...ink.map((each) => each.right));
      return { cut, off: Math.abs(left - right) / 2 };
    });
    assert.deepEqual(cut, [], id);
    assert.ok(off < 2, `${id} stands ${off}px off the middle`);
    await page.keyboard.press('Escape');
    await page.mouse.up();
  }
});

test('the element being set shows whole in a zone too narrow for it', async (t) => {
  const page = await dockPage(t);
  await show(page, { todo: true, studio: true, places: OWN });
  await page.focus('.composer-studio-handle');
  await page.keyboard.press('Home');
  const parts = () =>
    page.$$eval('[data-studio-id="usage"] .usage-part', (nodes) =>
      nodes.filter((node) => node.getClientRects().length).map((node) => node.dataset.part)
    );
  assert.deepEqual(await parts(), ['logo', 'amount'], 'folded');
  await page.click('[data-studio-id="usage"] > .composer-studio-face');
  assert.deepEqual(await parts(), ['logo', 'name', 'graph', 'amount', 'reset', 'name', 'graph', 'amount', 'reset']);
});
