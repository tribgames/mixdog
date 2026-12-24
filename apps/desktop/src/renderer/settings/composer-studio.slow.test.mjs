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
  ['a new task', { draft: true, workflows: 2 }],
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
