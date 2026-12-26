// Settings → Composer shows what the composer does: the same elements in the same places, the same separators, folded and
// hidden alike at every width, each as wide and as far along as there.
import assert from 'node:assert/strict';
import test from 'node:test';
import { isDeepStrictEqual } from 'node:util';
import { dockPage, show } from '../test-support/composer-dock-page.mjs';

const OWN = {
  'island-mid': [['goal', 'agents', 'line:1', 'files', 'git'], ['usage']],
  'composer-left': [['model', 'context', 'line:2', 'route']],
  'below-left': [['tokens', 'dot:1', 'speed']],
  'below-right': [['shells', 'branch']],
};

/** The composer in a scene and its settings page beside it, showing the same one. */
async function showBoth(page, scene) {
  await show(page, { todo: true, studio: true, ...scene });
  if (scene.draft) await page.click('.composer-studio-stage .mx-segments button:nth-child(2)');
}

/** Narrows the preview as its handle does; its width. */
async function narrow(page, steps) {
  const handle = '.composer-studio-handle';
  await page.focus(handle);
  await page.keyboard.press('End');
  for (let step = 0; step < steps; step += 1) await page.keyboard.press('ArrowLeft');
  return page.$eval(handle, (node) => Number(node.getAttribute('aria-valuenow')));
}

/** What the conversation's composer shows at a width, or the preview at its own. */
function shownBy(page, side, width) {
  return page.evaluate(
    async (side, target) => {
      const root = document.getElementById(side);
      const composer = root.querySelector('form.composer');
      if (target) {
        const beside = root.offsetWidth - composer.offsetWidth;
        // Down from a wider one, as the preview comes to its own: what folds unfolds only with room to spare.
        for (const next of [900, target + beside]) await window.resize(next);
        await window.settled();
      }
      const zoom = composer.currentCSSZoom;
      const { left, bottom, width: whole } = composer.getBoundingClientRect();
      const zones = {};
      const taken = {};
      const boxes = {};
      const rows = {};
      for (const [zone, places] of Object.entries(window.read(root))) {
        // The field of the preview has its row even while the layout puts nothing there.
        if (!Object.keys(places).length) continue;
        const node = root.querySelector(`[data-zone="${zone}"]`);
        const hidden = [...node.querySelectorAll('.composer-item[data-folded]')].map((item) => item.dataset.item);
        zones[zone] = { places, step: window.stepOf(zone, root), hidden };
        taken[zone] = 0;
        for (const item of node.querySelectorAll('.composer-item > *, .composer-separator')) {
          if (!item.getClientRects().length || !item.checkVisibility({ visibilityProperty: true })) continue;
          const box = item.getBoundingClientRect();
          boxes[item.closest('[data-item]').dataset.item] = [(box.left - left) / zoom, box.width / zoom];
          taken[zone] += box.width / zoom;
          if (zone === 'below') rows[item.closest('[data-item]').dataset.item] = (box.top - bottom) / zoom;
        }
      }
      return { width: Math.round(whole / zoom), zones, taken, boxes, rows };
    },
    side,
    width
  );
}

const sameRow = (root, studio, id) => Math.abs(root.rows[id] - studio.rows[id]) < 2;
const sameRows = (root, studio) =>
  isDeepStrictEqual(studio.zones, root.zones) && Object.keys(root.rows).every((id) => sameRow(root, studio, id));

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
    await showBoth(page, scene);
    const seen = new Set();
    for (const steps of [0, 3, 6, 9, 12, 15, 18, 19]) {
      const width = await narrow(page, steps);
      let root = await shownBy(page, 'root', width);
      const studio = await shownBy(page, 'studio');
      assert.equal(root.width, studio.width);
      if (!sameRows(root, studio)) {
        // Chrome cuts every length to 1/64 px, under the preview's zoom of 0.82 as well: up to 0.02 px off each, half a
        // pixel in all off a zone. One that is over the composer's room by less than that still has room in the preview,
        // as in a composer of the next whole width.
        root = await shownBy(page, 'root', width + 1);
        for (const [zone, taken] of Object.entries(root.taken))
          assert.ok(taken - studio.taken[zone] < 1, `${width}px, ${zone}: ${studio.taken[zone]} for ${taken}`);
      }
      assert.deepEqual(studio.zones, root.zones, `${width}px`);
      assert.deepEqual(Object.keys(studio.boxes), Object.keys(root.boxes), `${width}px`);
      for (const [id, [left, across]] of Object.entries(root.boxes)) {
        const [previewLeft, previewAcross] = studio.boxes[id];
        const off = Math.max(Math.abs(left - previewLeft), Math.abs(across - previewAcross));
        assert.ok(off < 2, `${width}px, ${id}: ${studio.boxes[id]} for ${root.boxes[id]}`);
        if (id in root.rows) assert.ok(sameRow(root, studio, id), `${width}px, row of ${id}`);
      }
      for (const { step, hidden } of Object.values(root.zones)) seen.add(step).add(hidden.length > 0);
    }
    if (!scene.draft) assert.ok(seen.has(0) && seen.has(3) && seen.has(true), `folded and hidden: ${[...seen]}`);
  });
}

test('the sample conversation stands clear of the scene switch and of the island in every look', async (t) => {
  const page = await dockPage(t);
  for (const width of [648, 900])
    for (const preset of ['simple', 'basic', 'detail', 'two']) {
      await page.$eval('#studio', (node, wide) => (node.style.width = `${wide}px`), width);
      await show(page, { todo: true, studio: true, preset });
      const { bars, over } = await page.evaluate(() => {
        const boxOf = (node) => node.getBoundingClientRect();
        const bars = [...document.querySelectorAll('.composer-studio-talk > i')].map(boxOf);
        const others = ['.composer-studio-stage > .mx-segments', '.composer-studio-island'].map((selector) =>
          boxOf(document.querySelector(selector))
        );
        const meets = (a, b) => a.left < b.right && b.left < a.right && a.top < b.bottom + 4 && b.top < a.bottom + 4;
        return {
          bars: bars.length,
          over: bars.flatMap((bar, at) => others.filter((box) => meets(bar, box)).map(() => at)),
        };
      });
      assert.ok(bars > 1, 'a question and its answer');
      assert.deepEqual(over, [], `${preset}, ${width}px: bars that touch what is over them`);
    }
});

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
      await showBoth(page, scene);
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

/** Presses what stands at a point as a finger does, over the DevTools protocol. */
async function fingerOf(page) {
  const cdp = await page.createCDPSession();
  const send = (type, ...at) =>
    cdp.send('Input.dispatchTouchEvent', { type, touchPoints: at.map(([x, y]) => ({ x, y })) });
  const frames = () =>
    page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  const middle = (selector) =>
    page.$eval(selector, (node) => {
      const { left, top, width, height } = node.getBoundingClientRect();
      return [left + width / 2, top + height / 2];
    });
  const slide = async (from, to) => {
    for (let step = 1; step <= 8; step += 1) {
      await send('touchMove', [from[0] + ((to[0] - from[0]) * step) / 8, from[1] + ((to[1] - from[1]) * step) / 8]);
      await frames();
    }
  };
  return {
    middle,
    /** Lifts what is there, takes it to a place, and lets go only after something else happened. */
    async broken(from, to, happens) {
      await send('touchStart', from);
      await page.waitForSelector('.composer-studio-board[data-lifting]');
      await slide(from, to);
      await happens(() => send('touchStart', to, [40, 60]));
      await page.waitForSelector('.composer-studio-board:not([data-lifting])');
      await send('touchEnd');
      await frames();
    },
    async swipe(from, to) {
      await send('touchStart', from);
      await slide(from, to);
      await send('touchEnd');
      await frames();
    },
    /** Holds still until it is lifted, then goes there; `over` looks before the finger lets go. */
    async carry(from, to, over = () => undefined) {
      await send('touchStart', from);
      await page.waitForSelector('.composer-studio-board[data-lifting]');
      await slide(from, to);
      const seen = await over();
      await send('touchEnd');
      await page.waitForSelector('.composer-studio-board:not([data-lifting])');
      await frames();
      return seen;
    },
  };
}

const PHONE_SIZES = [
  { width: 360, height: 760 },
  { width: 412, height: 870 },
];
const EVERY = {
  'island-start': [['agents', 'usage']],
  'island-mid': [['goal', 'files', 'git']],
  'island-end': [['branch', 'shells']],
  'composer-left': [['model', 'context']],
  'composer-right': [['speed']],
  'below-left': [['tokens', 'dot:1', 'cache']],
  'below-right': [['route', 'usage:claude']],
};

test('on a phone the preview is the composer as wide as it is there, arranged or not', async (t) => {
  for (const phone of PHONE_SIZES) {
    const page = await dockPage(t, { phone });
    for (const [name, scene] of [
      ['its own look', { untouched: true }],
      ['an arrangement', { places: OWN }],
      ['every zone full', { places: EVERY }],
      ['a new task', { untouched: true, draft: true, workflows: 2 }],
      ['a new task in one line', { draft: true, preset: 'basic' }],
    ]) {
      await showBoth(page, scene);
      const seen = await page.evaluate(() => {
        const shown = (root) => {
          const form = root.querySelector('form.composer');
          const box = form.getBoundingClientRect();
          const zoom = form.currentCSSZoom;
          // The controls themselves: a phone's own look is not drawn by zones.
          const controls = [
            ...root.querySelectorAll(
              '.composer-region :is(.session-goal-trigger, .composer-island-seg, .composer-usage-element, .model-trigger, .session-context-indicator, .composer-route-label, .mx-select-trigger, .branch-chip-trigger, [class*="composer-readout-item"])'
            ),
          ].filter((node) => node.checkVisibility({ visibilityProperty: true }) && node.getClientRects().length);
          return {
            width: Math.round(box.width / zoom),
            names: controls.map((node) => node.className.split(' ')[0]),
            middles: controls.map((node) => {
              const at = node.getBoundingClientRect();
              return [(at.left + at.width / 2 - box.left) / zoom, (at.top + at.height / 2 - box.top) / zoom];
            }),
          };
        };
        return { real: shown(document.getElementById('root')), preview: shown(document.getElementById('studio')) };
      });
      const at = `${phone.width}px, ${name}`;
      assert.equal(seen.preview.width, phone.width - 24, at);
      assert.equal(seen.real.width, seen.preview.width, at);
      assert.deepEqual(seen.preview.names, seen.real.names, at);
      seen.real.middles.forEach(([x, y], index) => {
        const [px, py] = seen.preview.middles[index];
        const off = `${at}, ${seen.real.names[index]}: ${[px, py]} for ${[x, y]}`;
        // Its own look keeps other words than a zone does in the same room.
        assert.ok((scene.untouched || Math.abs(x - px) < 4) && Math.abs(y - py) < 4, off);
      });
    }
  }
});

test('on a phone the picture of a new task in two rows has its pickers where the composer has them', async (t) => {
  // Its settings are wide enough here for the pictures to stand in full.
  const page = await dockPage(t, { phone: { width: 870, height: 412 } });
  await showBoth(page, { draft: true, preset: 'two' });
  const { real, picture } = await page.evaluate(() => {
    const boxOf = (selector) => document.querySelector(selector).getBoundingClientRect();
    /** How far along the field something starts, as a share of its width. */
    const along = (piece, field) => (boxOf(piece).left - boxOf(field).left) / boxOf(field).width;
    const thumb = '.composer-studio-looks [aria-pressed="true"] > [data-look="two"]';
    return {
      real: along('#root .composer-context-line :is(.mx-select-trigger, .branch-chip-trigger)', '#root form.composer'),
      picture: along(`${thumb} > i:first-child`, `${thumb} > [data-bar]`),
    };
  });
  assert.ok(Math.abs(real - picture) < 0.05, `${picture} for ${real}`);
});

test('on a phone a swipe over the pieces scrolls the page, and one held still goes where the finger takes it', async (t) => {
  const phone = PHONE_SIZES[0];
  const page = await dockPage(t, { phone });
  await page.addStyleTag({ content: '#root { height: 0 !important; overflow: hidden; }' });
  await show(page, { untouched: true, studio: true, todo: true });
  const { middle, swipe, carry } = await fingerOf(page);
  /** Where the page stands, once it has run out. */
  const scrolled = () =>
    page.$eval('#settings', async (node) => {
      for (let still = 0, last = -1; still < 5; last = node.scrollTop) {
        await new Promise(requestAnimationFrame);
        still = node.scrollTop === last ? still + 1 : 0;
      }
      return node.scrollTop;
    });
  const places = () =>
    page.evaluate(() => JSON.parse(localStorage.getItem('mixdog.desktop.phone-composer-layout.v1') ?? '{}').places);
  const chip = (id) => `button[data-studio-id="${id}"]`;
  const row = (zone) => `#studio [data-zone="${zone}"]`;

  const from = await middle(chip('project'));
  await swipe(from, [from[0], from[1] - 150]);
  assert.ok((await scrolled()) > 80, 'it scrolls');
  assert.equal(await places(), undefined, 'and changes nothing');

  // The preview is still there to drop into, over what scrolled.
  const start = await middle(chip('open:files'));
  const [, line] = await middle(row('below'));
  const before = await scrolled();
  await carry(start, [start[0], line + 30], async () => {
    assert.equal(await scrolled(), before, 'the page stays still under what is held');
  });
  assert.ok((await places())['below-left'][0].includes('open:files'), 'under the line is in the line');

  // Out of its place and out of the page's drawing of it: what was pressed is gone, the finger still holds.
  const piece = `[data-zone] [data-studio-id="open:files"] > .composer-studio-face`;
  const [, island] = await middle(row('island'));
  await carry(await middle(piece), [phone.width - 30, island]);
  assert.deepEqual((await places())['island-end'], [['open:files']]);
  await carry(await middle(piece), [phone.width / 2, phone.height - 60]);
  assert.equal(JSON.stringify(await places()).includes('open:files'), false, 'off the preview it is out');
  assert.ok(await page.$(chip('open:files')));
});

test('a second finger or a turn of the screen puts back what a finger holds', async (t) => {
  const [phone] = PHONE_SIZES;
  const page = await dockPage(t, { phone });
  await page.addStyleTag({ content: '#root { height: 0 !important; overflow: hidden; }' });
  await show(page, { places: { 'composer-left': [['model']], 'below-left': [['tokens']] }, studio: true, todo: true });
  const stored = () => page.evaluate(() => localStorage.getItem('mixdog.desktop.phone-composer-layout.v1'));
  const before = await stored();
  const { middle, broken } = await fingerOf(page);
  const turned = { width: phone.height, height: phone.width, isMobile: true, hasTouch: true };
  for (const happens of [(second) => second(), () => page.setViewport(turned)]) {
    const [, line] = await middle('#studio [data-zone="below"]');
    await broken(await middle('button[data-studio-id="outputs"]'), [phone.width / 2, line], happens);
    assert.equal(await stored(), before);
    assert.ok(await page.$('button[data-studio-id="outputs"]'));
  }
});

test('on a phone every control of the page is as large as a finger, and nothing runs off its side', async (t) => {
  for (const phone of [...PHONE_SIZES, { width: 870, height: 412 }]) {
    const page = await dockPage(t, { phone });
    for (const open of [null, 'usage', 'agents']) {
      await show(page, { studio: true, todo: true, places: EVERY });
      if (open) await page.tap(`[data-studio-rank="${open}"]`);
      const small = await page.evaluate(() => {
        const page = document.querySelector('.composer-studio');
        const wide = document.documentElement.clientWidth;
        const wrong = [];
        for (const node of page.querySelectorAll('button')) {
          if (!node.checkVisibility({ visibilityProperty: true }) || node.closest('[inert]')) continue;
          const { left, right, height } = node.getBoundingClientRect();
          const grown = Number.parseFloat(getComputedStyle(node, '::after').height) * node.currentCSSZoom || 0;
          const name = node.getAttribute('aria-label') ?? node.textContent;
          if (Math.max(height, grown) < 39.5) wrong.push(`${name} is ${Math.max(height, grown)}px high`);
          if (left < 0 || right > wide) wrong.push(`${name} leaves the screen`);
        }
        return wrong;
      });
      assert.deepEqual(small, [], `${phone.width}px, ${open ?? 'the pieces'}`);
    }
  }
});
