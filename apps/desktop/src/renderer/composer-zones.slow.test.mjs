// The user's layout around the composer, drawn by the whole dock in Chrome: places, folding, a new task's pickers.
import assert from 'node:assert/strict';
import test from 'node:test';
import { dockPage, show } from './test-support/composer-dock-page.mjs';

test('the default layout: one island, a field of one row, the readouts and the route with its model under it', async (t) => {
  const page = await dockPage(t);
  assert.deepEqual(await show(page, {}), {
    island: { 'island-mid': '[goal agents shells | branch files git]' },
    below: { 'below-left': 'tokens · speed · cache', 'below-right': 'route | model context' },
  });
  const boxes = await page.evaluate(() => {
    const box = (selector) => document.querySelector(selector).getBoundingClientRect();
    const gap = (left, right) => Math.round(box(right).left - box(left).right);
    const item = (id) => `[data-item="${id}"] > *`;
    return {
      steps: [window.stepOf('island'), window.stepOf('below')],
      frame: box('.composer-island').width === box('.composer-island-pill').width,
      field: box('form.composer').height,
      gaps: [
        gap(item('goal'), item('agents')),
        gap(item('route'), '[data-item="line:2"]'),
        gap('[data-item="line:2"]', item('model')),
      ],
    };
  });
  assert.deepEqual(boxes, { steps: [0, 0], frame: true, field: 42, gaps: [2, 2, 2] });
});

test("a layout of one's own: every element stands in its place, capsule and order, whoever draws it", async (t) => {
  const page = await dockPage(t);
  const shown = await show(page, {
    width: 1000,
    places: {
      'island-start': [['model', 'context']],
      'island-mid': [['goal'], ['tokens', 'dot:1', 'usage']],
      'island-end': [['git']],
      'composer-left': [['branch', 'line:1', 'cost', 'line:2', 'route']],
      'composer-right': [['files']],
      'below-left': [['shells', 'dot:2', 'agents']],
      'below-right': [['speed']],
    },
  });
  assert.deepEqual(shown, {
    island: { 'island-start': '[model context]', 'island-mid': '[goal] [tokens · usage]', 'island-end': '[git]' },
    // `cost` has nothing to tell, so one of the two lines around it goes too.
    composer: { 'composer-left': 'branch | route', 'composer-right': 'files' },
    below: { 'below-left': 'shells · agents', 'below-right': 'speed' },
  });
  const field = await page.evaluate(() => ({
    height: document.querySelector('form.composer').getBoundingClientRect().height,
    plusFirst:
      document.querySelector('.composer-tool').getBoundingClientRect().right <=
      document.querySelector('[data-item="branch"] > *').getBoundingClientRect().left,
    sendLast:
      document.querySelector('.composer-primary-actions').getBoundingClientRect().left >=
      document.querySelector('[data-item="files"] > *').getBoundingClientRect().right,
  }));
  assert.deepEqual(field, { height: 88, plusFirst: true, sendLast: true });
  await show(page, { places: { 'below-right': [['model']] } });
  assert.equal(await page.$eval('form.composer', (form) => form.getBoundingClientRect().height), 42);
});

test('each zone folds through the six steps, then hides in its own order, and nothing changes place', async (t) => {
  const page = await dockPage(t);
  const places = {
    'island-start': [['agents', 'usage']],
    'island-end': [['shells', 'files', 'git']],
    'below-left': [['usage:claude', 'tokens', 'dot:1', 'speed']],
    'below-right': [['route', 'line:1', 'model', 'context']],
  };
  const sweep = await page.evaluate(async (own) => {
    await window.show({
      width: 1160,
      places: own,
      hiding: { below: ['context', 'tokens', 'speed', 'route', 'usage:claude', 'model'] },
    });
    const widths = [];
    for (let width = 1160; width >= 160; width -= 12) widths.push(width);
    const sample = async (width) => {
      await window.resize(width);
      const zones = {};
      for (const zone of ['island', 'below']) {
        const node = document.querySelector(`[data-zone="${zone}"]`);
        const boxes = [...node.querySelectorAll('.composer-item > *')].filter((each) => each.getClientRects().length);
        const edge = document.querySelector('form.composer').getBoundingClientRect();
        zones[zone] = {
          step: window.stepOf(zone),
          hidden: [...node.querySelectorAll('.composer-item[data-folded]')].map((item) => item.dataset.item),
          shown: window.read()[zone],
          out: boxes.some((each) => {
            const box = each.getBoundingClientRect();
            return box.left < edge.left - 0.5 || box.right > edge.right + 0.5;
          }),
        };
      }
      return { width, ...zones };
    };
    const down = [];
    for (const width of widths) down.push(await sample(width));
    await window.resize(1160);
    return {
      down,
      back: window.read(),
      full: down[0],
      order: { island: window.hidingOrder('island'), below: window.hidingOrder('below') },
    };
  }, places);
  for (const zone of ['island', 'below']) {
    const seen = sweep.down.map((sample) => sample[zone]);
    assert.deepEqual([...new Set(seen.map(({ step }) => step))], [0, 1, 2, 3, 4, 5], `${zone}: every step, in turn`);
    for (const { step, hidden } of seen) {
      if (step < 5) assert.deepEqual(hidden, [], `${zone}: nothing hides before the last step`);
      assert.deepEqual(
        [...hidden].sort(),
        sweep.order[zone].slice(0, hidden.length).sort(),
        `${zone}: hides in its order`
      );
    }
    assert.ok(seen.at(-1).hidden.length > 0, `${zone}: the narrowest hides something`);
    const names = (places) => Object.entries(places).map(([place, text]) => [place, text.match(/[a-z:]+/g) ?? []]);
    const home = new Map(names(seen[0].shown));
    for (const { shown, hidden } of seen) {
      for (const [place, ids] of names(shown)) {
        assert.deepEqual(
          ids,
          home.get(place).filter((id) => !hidden.includes(id)),
          `${zone}: ${place} keeps its elements in order`
        );
      }
    }
  }
  assert.deepEqual(
    sweep.down
      .filter((sample) => sample.width >= 300 && (sample.island.out || sample.below.out))
      .map(({ width }) => width),
    [],
    'nothing leaves the composer’s width'
  );
  assert.deepEqual(sweep.back, { island: sweep.full.island.shown, below: sweep.full.below.shown });
});

const PICKERS = ['project', 'route', 'branch'];
for (const [name, scene] of [
  ['few elements', { places: { 'island-start': [['goal']], 'island-mid': [['files']], 'island-end': [['git']] } }],
  [
    'a crowded start',
    {
      places: {
        'island-start': [['goal'], ['agents', 'usage']],
        'island-mid': [['files', 'git']],
        'island-end': [['branch', 'shells']],
      },
    },
  ],
  [
    'a crowded end',
    { places: { 'island-mid': [['files'], ['git']], 'island-end': [['usage', 'route', 'model', 'context']] } },
  ],
  ['no middle', { places: { 'island-start': [['goal', 'agents', 'usage', 'model']], 'island-end': [['git']] } }],
  ['a waiting resume', { resume: true, places: { 'island-start': [['goal', 'agents']], 'island-end': [['git']] } }],
  [
    'the pickers of a new task at one side',
    {
      draft: true,
      workflows: 2,
      places: { 'island-start': [PICKERS], 'island-mid': [['usage']], 'island-end': [['model', 'context']] },
    },
  ],
  [
    'the pickers of a new task in the middle',
    {
      draft: true,
      workflows: 2,
      places: { 'island-start': [['usage']], 'island-mid': [PICKERS], 'island-end': [['model']] },
    },
  ],
]) {
  test(`the island, ${name}: nothing overlaps or leaves it at any width, and its middle gives way only then`, async (t) => {
    const page = await dockPage(t);
    await show(page, { todo: !scene.resume, width: 1100, ...scene });
    const wrong = await page.evaluate(async () => {
      const round = Math.round;
      const look = () => {
        const found = [];
        const room = document.querySelector('form.composer').getBoundingClientRect();
        const capsules = [...document.querySelectorAll('.composer-island-capsule')]
          .map((node) => ({ node, place: node.parentElement.dataset.place, box: node.getBoundingClientRect() }))
          .filter(({ box }) => box.width > 0);
        const edges = { 'island-start': [], 'island-mid': [], 'island-end': [] };
        capsules.forEach(({ node, place, box }, index) => {
          edges[place].push(box.left - room.left, box.right - room.left);
          if (box.left < room.left - 1 || box.right > room.right + 1) found.push(`${place} leaves the island`);
          const gap = index ? box.left - capsules[index - 1].box.right : 7;
          if (gap < 6) found.push(`${place} stands ${round(gap)}px from the one before it`);
          let end = box.left;
          for (const item of node.querySelectorAll('.composer-item > *')) {
            const inner = item.getBoundingClientRect();
            if (!inner.width) continue;
            const id = item.closest('.composer-item').dataset.item;
            if (inner.left < end - 0.5 || inner.right > box.right) found.push(`${id} runs over`);
            end = inner.right;
          }
        });
        const { 'island-start': start, 'island-mid': mid, 'island-end': last } = edges;
        if (mid.length) {
          const free = (room.width - (Math.max(...mid) - Math.min(...mid))) / 2;
          const push = Math.max(0, Math.max(0, ...start) + 8 - free);
          const pull = Math.max(0, room.width - Math.min(room.width, ...last) + 8 - free);
          const off = (Math.max(...mid) + Math.min(...mid) - room.width) / 2;
          if (Math.abs(off - (start.length ? push : 0) + (last.length ? pull : 0)) > 1.5)
            found.push(`the middle is ${round(off)}px off`);
        }
        return { found, at: JSON.stringify(edges) };
      };
      const wrong = [];
      const widths = Array.from({ length: 30 }, (_, index) => 1100 - index * 27).filter((width) => width >= 320);
      for (const width of [...widths, 320, ...widths.toReversed()]) {
        await window.resize(width);
        const { found, at } = look();
        await window.resize(width);
        if (look().at !== at) found.push('it moves on its own');
        if (found.length) wrong.push(`${width}px: ${[...new Set(found)].join(', ')}`);
      }
      return wrong;
    });
    assert.deepEqual(wrong, []);
  });
}

test('a new task shows what it chooses and its model under the field, nothing over it, and keeps that look of its own', async (t) => {
  const page = await dockPage(t);
  const line = { island: {}, below: { 'below-left': 'project route branch', 'below-right': 'model context' } };
  const chips = () =>
    page.$$eval(
      '[data-zone="below"] :is(.composer-project-context, .composer-route-workflow, .branch-chip-trigger)',
      (nodes) => nodes.map((node) => node.textContent.trim())
    );
  assert.deepEqual(await show(page, { draft: true, workflows: 2 }), line);
  assert.deepEqual(await chips(), ['mixdog', 'Default', 'Swarm', 'main']);
  const box = () =>
    page.evaluate(() => {
      const composer = document.querySelector('form.composer').getBoundingClientRect();
      const region = document.querySelector('.composer-region').getBoundingClientRect();
      const lefts = [...document.querySelectorAll('[data-place="below-left"] .composer-item > *')].map((node) =>
        node.getBoundingClientRect()
      );
      return {
        field: composer.height,
        above: composer.top - region.top,
        gaps: lefts.slice(1).map((next, at) => Math.round(next.left - lefts[at].right)),
      };
    });
  const plain = { field: 42, above: 0, gaps: [2, 2, 2] };
  assert.deepEqual(await box(), plain);
  // What only a conversation has takes no room.
  const places = {
    'island-mid': [['goal', 'open:terminal'], ['time']],
    'composer-left': [['open:browser', 'shells']],
    'below-left': [['project', 'cost', 'route', 'open:visualize', 'branch']],
    'below-right': [['model', 'context']],
  };
  assert.deepEqual(await show(page, { draft: true, workflows: 2, places }), line);
  assert.deepEqual(await box(), plain);
  // One workflow leaves nothing to choose.
  assert.deepEqual(await show(page, { draft: true }), line);
  assert.deepEqual(await chips(), ['mixdog', 'Swarm', 'main']);

  assert.deepEqual(await show(page, { draft: true, preset: 'two' }), {
    island: {},
    composer: { 'composer-left': 'model context' },
    below: { 'below-left': 'project route branch' },
  });
});

test("a new task's pickers stand where its layout has them, the rest at the start of below left, and none hides", async (t) => {
  const page = await dockPage(t);
  assert.deepEqual(await show(page, { draft: true, places: { 'below-right': [['model']] } }), {
    island: {},
    below: { 'below-left': 'project route branch', 'below-right': 'model' },
  });
  assert.deepEqual(
    await show(page, { draft: true, places: { 'island-end': [['branch']], 'composer-left': [['model', 'route']] } }),
    {
      island: { 'island-end': '[branch]' },
      composer: { 'composer-left': 'model route' },
      below: { 'below-left': 'project' },
    }
  );
});

/** The controls of the line in sight, each clear of the one before it, within the composer and there to be pressed. */
const narrowLine = (page, width) =>
  page.evaluate(async (room) => {
    await window.resize(room);
    const composer = document.querySelector('form.composer').getBoundingClientRect();
    const controls = [
      ...document.querySelectorAll('[data-zone="below"] :is(.mx-select-trigger, .branch-chip-trigger, .model-trigger)'),
    ].filter((node) => node.checkVisibility({ visibilityProperty: true }));
    const boxes = controls.map((node) => node.getBoundingClientRect());
    return {
      shown: window.read().below,
      rows: new Set(boxes.map((box) => Math.round(box.top + box.height / 2))).size,
      apart: boxes.slice(1).every((box, at) => box.left >= boxes[at].right - 0.5 || box.top >= boxes[at].bottom),
      within: boxes.every((box) => box.width > 20 && box.right <= composer.right + 0.5),
      pressed: controls.every((node, at) =>
        node.contains(
          document.elementFromPoint(boxes[at].left + boxes[at].width / 2, boxes[at].top + boxes[at].height / 2)
        )
      ),
    };
  }, width);

test('a new task keeps its model in every pane: what does not fit one row takes two', async (t) => {
  const page = await dockPage(t);
  const shown = { 'below-left': 'project route branch', 'below-right': 'model context' };
  for (const workflows of [1, 2]) {
    await show(page, { draft: true, workflows });
    for (const [width, rows] of [
      [768, 1],
      [420, 2],
      [380, 2],
      [330, 2],
      [320, 2],
      [768, 1],
    ]) {
      const seen = await narrowLine(page, width);
      assert.deepEqual(seen, { shown, rows, apart: true, within: true, pressed: true }, `${width}px`);
    }
  }
});

test('a new task keeps its model in every pane however the user arranged it, as long as the layout has it', async (t) => {
  const page = await dockPage(t);
  const pickers = ['project', 'route', 'branch'];
  const line = { 'below-left': [pickers], 'below-right': [['model', 'context']] };
  for (const [name, places] of Object.entries({
    'more in the island': { ...line, 'island-mid': [['open:files', 'usage', 'others']] },
    'more in the field': { ...line, 'composer-left': [['usage']] },
    'more in the line': {
      'below-left': [[...pickers, 'usage']],
      'below-right': [['model', 'context', 'usage:claude']],
    },
    'no context': { ...line, 'below-right': [['model']] },
    'the model among the pickers': { 'below-left': [['project', 'model', 'route', 'branch']] },
    'all at the right': { 'below-right': [[...pickers, 'model', 'context']] },
    'the model in the field': { 'below-left': [pickers], 'composer-left': [['model', 'context', 'usage']] },
    'all in the field': { 'composer-left': [[...pickers, 'model', 'context']] },
    'the model in the island': { 'below-left': [pickers], 'island-mid': [['usage', 'model']] },
  })) {
    await show(page, { draft: true, workflows: 2, places });
    for (const width of [768, 420, 380, 330, 320]) {
      const seen = await page.evaluate(async (room) => {
        await window.resize(room);
        const composer = document.querySelector('form.composer').getBoundingClientRect();
        const model = document.querySelector('.composer-item .model-trigger');
        const { left, right, top, width: wide, height } = model.getBoundingClientRect();
        return {
          pressed: model.contains(document.elementFromPoint(left + wide / 2, top + height / 2)),
          named: wide > 80,
          within: left >= composer.left && right <= composer.right,
          pickers: document.querySelectorAll(
            '.composer-item:not([data-folded]) :is(.mx-select-trigger, .branch-chip-trigger)'
          ).length,
        };
      }, width);
      assert.deepEqual(seen, { pressed: true, named: true, within: true, pickers: 4 }, `${name}, ${width}px`);
    }
  }
});

test('arranging the conversation leaves a new task as it was, and the reverse', async (t) => {
  const page = await dockPage(t);
  const fresh = await show(page, { draft: true });
  const own = { 'island-mid': [['goal', 'model']], 'composer-left': [['shells', 'branch']] };
  const talk = await show(page, { places: own });
  assert.deepEqual(await page.evaluate(() => window.reshow({ draft: true })), fresh);
  await show(page, { draft: true, places: { 'island-end': [['project', 'model']] } });
  assert.deepEqual(await page.evaluate(() => window.reshow({})), talk);
});

test('the first message changes a new task over to the conversation in one commit: the same field, where it was', async (t) => {
  const page = await dockPage(t);
  const talk = (await show(page, {})).below;
  // In a narrow pane the line gives its second row back, whose room stays under it.
  for (const width of [768, 600, 420, 380, 330]) {
    await show(page, { draft: true, width });
    await page.type('form.composer textarea', 'and then');
    const seen = await page.evaluate(async () => {
      const field = document.querySelector('form.composer textarea');
      const place = () => {
        const now = document.querySelector('form.composer textarea');
        const { left, top, width, height } = now.getBoundingClientRect();
        const kept = [now === field, document.activeElement === field, now.value, left, width, height].join();
        return { kept, top };
      };
      const before = place();
      window.firstSend();
      const places = [place()];
      const pickers = document.querySelectorAll('.composer-project-context, .composer-route-workflow').length;
      const { below } = window.read();
      for (let frames = 0; frames < 30; frames += 1) {
        await new Promise(requestAnimationFrame);
        places.push(place());
      }
      return {
        same: places.every(({ kept }) => kept === before.kept),
        down: [...new Set(places.map(({ top }) => top - before.top))],
        text: field.value,
        pickers,
        below,
      };
    });
    const { below, ...held } = seen;
    assert.deepEqual(held, { same: true, down: [0], text: 'and then', pickers: 0 }, `${width}px`);
    if (width === 768) assert.deepEqual(below, talk, 'the conversation has its line at once');
  }
});

test("the workflow's name shows from the second workflow on, in every preset that has the route", async (t) => {
  const page = await dockPage(t);
  const label = () => page.$eval('[data-item="route"] .composer-route-label', (node) => node.innerText.trim());
  const own = { 'composer-left': [['route']] };
  for (const scene of [{ preset: 'detail' }, { preset: 'two' }, { places: own }]) {
    for (const [workflows, words] of [
      [1, 'Swarm'],
      [2, 'Default · Swarm'],
      [3, 'Default · Swarm'],
    ]) {
      await show(page, { ...scene, workflows });
      assert.equal(await label(), words, JSON.stringify({ ...scene, workflows }));
    }
  }
});

test('a segment outside the island opens its panel in the island’s place, and an empty island takes no room for it', async (t) => {
  const page = await dockPage(t);
  await show(page, { places: { 'below-left': [['goal', 'shells']], 'below-right': [['files', 'model']] } });
  const read = () =>
    page.evaluate(() => {
      const island = document.querySelector('.composer-island');
      const composer = document.querySelector('form.composer').getBoundingClientRect();
      return {
        mode: island.dataset.mode,
        gap: Math.round(composer.top - island.getBoundingClientRect().bottom),
        dock: document.querySelector('.composer-region').getBoundingClientRect().height,
      };
    });
  const rest = await read();
  assert.equal(rest.mode, 'pill');
  for (const [id, panel] of [
    ['goal', '.session-goal-drawer'],
    ['shells', '.composer-island-panel'],
    ['files', '.turn-review-files-panel'],
  ]) {
    await page.click(`[data-zone="below"] [data-item="${id}"] button`);
    await page.waitForFunction((selector) => document.querySelector(selector)?.getClientRects().length > 0, {}, panel);
    await page.evaluate(() => window.settled());
    assert.deepEqual(await read(), { mode: 'panel', gap: 12, dock: rest.dock }, id);
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => document.querySelector('.composer-island').dataset.mode === 'pill');
  }
});

test('a waiting quota resume shows whatever the layout, and a model it leaves out still opens from elsewhere', async (t) => {
  const page = await dockPage(t);
  const shown = await show(page, { resume: true, places: { 'below-left': [['goal']] } });
  assert.deepEqual(shown, { island: { 'island-mid': '[quota-resume]' }, below: { 'below-left': 'goal' } });
  await page.evaluate(() => window.resize(180));
  assert.deepEqual((await page.evaluate(() => window.read())).island, { 'island-mid': '[quota-resume]' });
  assert.equal(await page.evaluate(() => window.requestModel()), true, 'the request is answered');
  await page.waitForSelector('.route-sheet-flyout, .route-sheet');
  const sheet = await page.$eval('.route-sheet', (node) => node.getBoundingClientRect().toJSON());
  assert.ok(sheet.width > 0 && sheet.top > 100, `the sheet stands at the composer: ${JSON.stringify(sheet)}`);
});

test('a waiting quota resume folds after the words around it, and always tells that it is one', async (t) => {
  const page = await dockPage(t);
  await show(page, { resume: true, width: 1160 });
  const sweep = await page.evaluate(async () => {
    const seen = [];
    for (let width = 1160; width >= 300; width -= 8) {
      await window.resize(width);
      const pill = document.querySelector('.composer-island-pill');
      seen.push({
        width,
        room: document.querySelector('.composer-island-stage').clientWidth,
        pill: pill.getBoundingClientRect().width,
        step: window.stepOf('island'),
        notice: [...pill.querySelectorAll('.composer-island-seg-resume > span')]
          .filter((part) => part.checkVisibility())
          .map((part) => part.textContent)
          .join(' '),
        goalTime: pill.querySelector('.session-goal-trigger-time').checkVisibility(),
      });
    }
    return seen;
  });
  const natural = sweep[0].pill;
  assert.equal(sweep[0].step, 0);
  for (const { width, room, step, notice, goalTime } of sweep) {
    const at = `${width}px, step ${step}`;
    if (step > 0) assert.ok(room < natural, `${at}: folds only where the whole does not fit`);
    const whole = /^Resumes in GPT-6\.2-Astra at \S.* 4h \d+m$/;
    assert.match(notice, step < 4 ? whole : /^Resumes at \d[\d/:. ]*$/, at);
    assert.equal(goalTime, step < 5, `${at}: the goal's time goes after the notice is short`);
  }
  assert.equal(sweep.find(({ width }) => width === 768).step, 3, 'an ordinary pane folds words alone');
  assert.deepEqual([...new Set(sweep.map(({ step }) => step))], [0, 3, 4, 5]);
});

test('a pane kept off screen watches and reads nothing in its zones, and stands right in the commit that shows it', async (t) => {
  const page = await dockPage(t);
  await page.evaluate(() => {
    const inZone = (node) => node instanceof Element && node.closest('.composer-zone, .composer-island-pill') !== null;
    const live = new Map();
    for (const { prototype } of [ResizeObserver, MutationObserver]) {
      const { observe, disconnect } = prototype;
      prototype.observe = function (target, options) {
        live.set(this, [...(live.get(this) ?? []), target]);
        observe.call(this, target, options);
      };
      prototype.disconnect = function () {
        live.delete(this);
        disconnect.call(this);
      };
    }
    let fonts = 0;
    for (const [name, step] of [
      ['addEventListener', 1],
      ['removeEventListener', -1],
    ]) {
      const own = document.fonts[name];
      document.fonts[name] = function (...args) {
        fonts += step;
        own.apply(this, args);
      };
    }
    // The slot's height has a watcher of its own on the pill's box (useIslandSlotPresence).
    const byFit = ([observer, targets]) =>
      targets.filter((node) =>
        node.matches?.(
          observer instanceof MutationObserver
            ? '.composer-zone, .composer-island-pill'
            : '.composer-zone, .composer-place'
        )
      );
    window.watching = () => ({ zones: [...live].flatMap(byFit).length, fonts });
    window.reads = 0;
    const markup = Object.getOwnPropertyDescriptor(Element.prototype, 'innerHTML');
    Object.defineProperty(Element.prototype, 'innerHTML', {
      ...markup,
      get() {
        if (inZone(this)) window.reads += 1;
        return markup.get.call(this);
      },
    });
    const box = Element.prototype.getBoundingClientRect;
    Element.prototype.getBoundingClientRect = function () {
      if (inZone(this)) window.reads += 1;
      return box.call(this);
    };
  });
  await show(page, { width: 1160 });
  const seen = await page.evaluate(async () => {
    const state = () => ({ steps: [window.stepOf('island'), window.stepOf('below')], shown: window.read() });
    const shown = window.watching();
    // Folded by a hair: what gave way waits for room to spare, and does after a time off screen too.
    let width = 1160;
    while (window.stepOf('island') === 0) {
      width -= 8;
      await window.resize(width);
    }
    await window.resize(width + 8);
    const kept = window.stepOf('island');
    window.setActive(false);
    const hidden = window.watching();
    window.setActive(true);
    const back = window.stepOf('island');

    window.setActive(false);
    window.reads = 0;
    await window.resize(400);
    await window.stream(97_000);
    window.offerWorkflows(2);
    await window.settled();
    const { reads } = window;
    window.setActive(true);
    return { shown, kept, hidden, back, reads, first: state(), later: await window.settled().then(state) };
  });
  assert.ok(seen.shown.zones > 0 && seen.shown.fonts > 0, JSON.stringify(seen.shown));
  assert.deepEqual(seen.hidden, { zones: 0, fonts: 0 });
  assert.equal(seen.reads, 0);
  assert.equal(seen.kept, 3);
  assert.equal(seen.back, seen.kept);
  assert.deepEqual(seen.first, seen.later, 'nothing moves after it');
  await show(page, { width: 400, workflows: 2 });
  assert.deepEqual(seen.first.shown, await page.evaluate(() => window.read()), 'as one that was on screen all along');
});

test('a group room has no row and no bar for what it does not show', async (t) => {
  const page = await dockPage(t);
  const island = { 'island-mid': '[goal agents shells]' };
  const own = { 'island-start': [['context']], 'island-mid': [['goal']], 'composer-right': [['model']] };
  for (const [scene, zones] of [
    [{ preset: 'simple' }, { island }],
    [{ preset: 'basic' }, { island, below: { 'below-left': 'tokens' } }],
    [{ preset: 'detail' }, { island, below: { 'below-left': 'tokens' } }],
    [{ preset: 'two' }, { island, below: { 'below-left': 'tokens' } }],
    [{ places: own }, { island: { 'island-mid': '[goal]' } }],
  ]) {
    const name = JSON.stringify(scene);
    assert.deepEqual(await show(page, { ...scene, room: true }), zones, name);
    const drawn = await page.evaluate(() => ({
      field: document.querySelector('form.composer').getBoundingClientRect().height,
      spread: document.querySelector('.composer-island').hasAttribute('data-spread'),
    }));
    assert.deepEqual(drawn, { field: 42, spread: false }, name);
  }
});

test('/model opens at the composer wherever the layout has the model, folded, behind a panel or not', async (t) => {
  const page = await dockPage(t);
  const rest = [['goal', 'agents', 'shells', 'files', 'git']];
  const first = ['model', 'context', 'route', 'git'];
  const layouts = {
    'a capsule of its own': { 'island-start': [['model']], 'island-mid': rest },
    'the last of three capsules': {
      'island-start': [['goal']],
      'island-mid': [['agents', 'shells']],
      'island-end': [['git'], ['model']],
    },
    'the one capsule': { 'island-mid': [['model', ...rest[0]]] },
    'the field': { 'composer-left': rest, 'composer-right': [['model']] },
    'the line': { 'below-left': rest, 'below-right': [['model']] },
    nowhere: { 'below-left': rest },
  };
  for (const [name, places] of Object.entries(layouts)) {
    const hiding = { island: first, composer: first, below: first };
    for (const [width, open] of [
      [1000, false],
      [1000, true],
      [190, false],
    ]) {
      await show(page, { width: 1000, places, hiding });
      if (open) {
        await page.click('.composer-island-seg-agents');
        await page.evaluate(() => window.settled());
      }
      const seen = await page.evaluate(async (room) => {
        await window.resize(room);
        const item = document.querySelector('[data-item="model"]');
        const box = (node) => node.getBoundingClientRect();
        const anchor = box(document.querySelector('.model-trigger'));
        const form = box(document.querySelector('form.composer'));
        // The place the model stood in alone, as a read of the widths lays it out.
        const alone = item?.hasAttribute('data-folded') ? item.closest('[data-empty]') : null;
        const zone = alone?.closest('[data-zone]');
        zone?.setAttribute('data-measuring', '');
        const position = alone ? getComputedStyle(alone).position : 'static';
        zone?.removeAttribute('data-measuring');
        window.requestModel();
        return {
          folded: item?.hasAttribute('data-folded'),
          position,
          anchored:
            anchor.width > 0 &&
            anchor.height > 0 &&
            anchor.left < form.right &&
            anchor.right > form.left &&
            anchor.bottom > form.top - 60 &&
            anchor.top < form.bottom + 60,
          anchor: { ...anchor.toJSON() },
        };
      }, width);
      const at = `${name}, ${width}px${open ? ', a panel open' : ''}: ${JSON.stringify(seen)}`;
      if (name !== 'nowhere') assert.equal(seen.folded, width === 190, at);
      assert.equal(seen.anchored, true, at);
      assert.equal(seen.position, 'static', at);
      await page.waitForSelector('.route-sheet');
      const sheet = await page.$eval('.route-sheet', (node) => node.getBoundingClientRect().toJSON());
      assert.ok(sheet.width > 0 && Math.abs(sheet.bottom - seen.anchor.top) < 60, `${at} ${JSON.stringify(sheet)}`);
    }
  }
});

test('a composer that changes between a PC and a phone opens its panels in sight on either side', async (t) => {
  const page = await dockPage(t);
  const layout = (phone) =>
    page.evaluate((on) => {
      document.documentElement.toggleAttribute('data-mixdog-mobile-tabs', on);
      return document.querySelector('.composer-region') && window.settled();
    }, phone);
  const panels = [
    ['.session-goal-trigger', '.session-goal-drawer'],
    ['.composer-island-seg-branch', '.composer-island-branch-panel'],
    ['.composer-island-git button', '.composer-island-git-panel'],
    ['.turn-review-segment', '.turn-review-files-panel'],
    ['.composer-island-seg-agents', '.composer-island-panel'],
  ];
  /** Each panel's box, opened on the side the composer is on. */
  const opened = async (at) => {
    const boxes = {};
    for (const [segment, panel] of panels) {
      await page.click(`.composer-island ${segment}`);
      await page.evaluate(() => window.settled());
      boxes[panel] = await page.evaluate((selector) => {
        const node = document.querySelector(`.composer-island ${selector}`);
        const { left, top, width, height } = node?.getBoundingClientRect() ?? {};
        return { shown: node?.checkVisibility({ visibilityProperty: true }) ?? false, left, top, width, height };
      }, panel);
      const { shown, width, height } = boxes[panel];
      assert.ok(shown && width > 200 && height > 40, `${at}: ${panel} ${JSON.stringify(boxes[panel])}`);
      await page.keyboard.press('Escape');
      await page.waitForFunction(() => document.querySelector('.composer-island').dataset.mode === 'pill');
      await page.evaluate(() => window.settled());
    }
    return boxes;
  };
  const mounted = {};
  for (const phone of [false, true]) {
    await layout(phone);
    await show(page, { width: 768 });
    mounted[phone] = await opened(phone ? 'a phone' : 'a PC');
  }
  // From the phone it is on now, and back.
  for (const phone of [false, true, false]) {
    await layout(phone);
    const at = phone ? 'changed to a phone' : 'changed to a PC';
    assert.deepEqual(await opened(at), mounted[phone], at);
  }
});

test('what gave way waits for room to spare, and other elements never run over for it', async (t) => {
  const page = await dockPage(t);
  const line = (...args) => page.evaluate((...given) => window.plainLine(...given), ...args);
  const ids = ['cost', 'speed', 'shells', 'goal', 'model'];
  const boxes = { cost: 60, speed: 80, model: 60 };
  assert.deepEqual(await line(ids, 130, boxes), { hidden: ['cost', 'speed'], over: 0 });
  assert.deepEqual(await line(null, 142 + 23, boxes), { hidden: ['cost', 'speed'], over: 0 });
  assert.deepEqual(await line(null, 142 + 24, boxes), { hidden: ['cost'], over: 0 });
  assert.deepEqual(await line(null, 130, boxes), { hidden: ['cost', 'speed'], over: 0 });
  assert.deepEqual(await line(null, 130, { shells: 60, goal: 60, model: 60 }), { hidden: ['shells'], over: 0 });
});

test('every dot stands in the middle of what it parts, whatever the figures read, on a PC and on a phone', async (t) => {
  const gaps = (page) =>
    page.evaluate(() => {
      const zone = document.querySelector('#root .composer-model-line');
      const drawn = [];
      const walker = document.createTreeWalker(zone, NodeFilter.SHOW_TEXT | NodeFilter.SHOW_ELEMENT);
      for (let node = walker.nextNode(); node; node = walker.nextNode()) {
        const element = node.nodeType === Node.TEXT_NODE ? node.parentElement : node;
        if (node === element && node.tagName !== 'svg') continue;
        if (!element.checkVisibility({ visibilityProperty: true })) continue;
        const range = document.createRange();
        range.selectNode(node);
        const { left, right } = range.getBoundingClientRect();
        if (right > left) drawn.push({ text: node.textContent.trim(), left, right });
      }
      drawn.sort((a, b) => a.left - b.left);
      return drawn.flatMap(({ text, left, right }, at) =>
        text === '·' ? [[left - drawn[at - 1].right, drawn[at + 1].left - right]] : []
      );
    });
  for (const phone of [undefined, { width: 412, height: 915 }]) {
    const page = await dockPage(t, { phone });
    for (const scene of phone ? [{ untouched: true, style: 'basic' }, { preset: 'basic' }] : [{}, { preset: 'two' }]) {
      await show(page, scene);
      for (const outputTokens of [84_000, 7_000, 131_000]) {
        await page.evaluate((tokens) => window.stream(tokens), outputTokens);
        await page.evaluate(() => window.settled());
        const at = `${phone ? 'phone' : 'PC'} ${JSON.stringify(scene)}, ${outputTokens}`;
        const dots = await gaps(page);
        assert.ok(dots.length > 0, `${at}: a dot shows`);
        for (const [before, after] of dots) assert.ok(Math.abs(before - after) <= 1, `${at}: ${before} and ${after}`);
      }
    }
  }
});

test('typing and a streamed speed fit no zone', async (t) => {
  const page = await dockPage(t);
  await show(page, {});
  await page.focus('form.composer textarea');
  const reads = await page.evaluate(() => {
    window.zoneReads = 0;
    window.speedItem = document.querySelector('[data-item="speed"] .composer-readout-item');
    const markup = Object.getOwnPropertyDescriptor(Element.prototype, 'innerHTML');
    Object.defineProperty(Element.prototype, 'innerHTML', {
      ...markup,
      get() {
        if (this.closest('[data-zone]')) window.zoneReads += 1;
        return markup.get.call(this);
      },
    });
    const own = Element.prototype.getBoundingClientRect;
    Element.prototype.getBoundingClientRect = function read() {
      if (this.closest?.('[data-zone]')) window.zoneReads += 1;
      return own.call(this);
    };
    return window.zoneReads;
  });
  assert.equal(reads, 0);
  await page.keyboard.type('hello there');
  assert.equal(await page.evaluate(() => window.zoneReads), 0, 'typing');
  const before = await page.$eval('[data-item="speed"]', (node) => node.textContent);
  await page.evaluate(() => window.stream(97_000));
  await page.evaluate(() => window.settled());
  assert.notEqual(await page.$eval('[data-item="speed"]', (node) => node.textContent), before, 'the speed moved on');
  assert.equal(await page.evaluate(() => window.zoneReads), 0, 'streaming');
  assert.equal(await page.evaluate(() => window.speedItem.isConnected), true, 'the item stands, its figure changes');
});

test('a phone that arranged nothing draws its own fixed look; one that did draws every element where it was put', async (t) => {
  const page = await dockPage(t, { phone: { width: 360, height: 760 } });
  const fixed = () =>
    page.evaluate(() => {
      const shown = (selector) =>
        [...document.querySelectorAll(selector)].filter((node) => node.getClientRects().length);
      return {
        zones: document.querySelectorAll('#root [data-zone]').length,
        card: shown('#root form.composer[data-card] .model-trigger').length,
        route: shown('#root .composer-model-line[data-card="detail"] > .composer-route-label').length,
        pickers: shown('#root .composer-context-line :is(.mx-select-trigger, .branch-chip-trigger)').length,
      };
    });
  await show(page, { untouched: true });
  assert.deepEqual(await fixed(), { zones: 0, card: 1, route: 1, pickers: 0 });
  await show(page, { untouched: true, draft: true });
  assert.deepEqual(await fixed(), { zones: 0, card: 1, route: 0, pickers: 3 });
  // The basic look of two rows is that one.
  await show(page, {});
  assert.equal((await fixed()).zones, 0);

  const places = {
    'island-start': [['agents']],
    'island-end': [['git']],
    'composer-left': [['shells', 'context']],
    'composer-right': [['files']],
    'below-left': [['model']],
    'below-right': [['tokens']],
  };
  assert.deepEqual(await show(page, { places }), {
    island: { 'island-start': '[agents]', 'island-end': '[git]' },
    composer: { 'composer-left': 'shells context', 'composer-right': 'files' },
    below: { 'below-left': 'model', 'below-right': 'tokens' },
  });
  const line = () =>
    page.evaluate(() => {
      const box = (selector) => document.querySelector(selector).getBoundingClientRect();
      return [box('#root [data-zone="below"]').height, box('#root [data-item="model"] > *').left < 24];
    });
  assert.deepEqual(await line(), [36, true], 'a touch box makes the line no taller, and the left stays the left');
  assert.equal(await page.$eval('#root form.composer', (form) => form.hasAttribute('data-card')), true);
  assert.deepEqual(await show(page, { places: { 'below-left': [['model']] } }), {
    island: {},
    below: { 'below-left': 'model' },
  });
  assert.equal(await page.$eval('#root form.composer', (form) => form.hasAttribute('data-card')), false);

  const own = { 'island-mid': [['project', 'branch']], 'composer-left': [['route']], 'below-right': [['model']] };
  assert.deepEqual(await show(page, { draft: true, places: own }), {
    island: { 'island-mid': '[project branch]' },
    composer: { 'composer-left': 'route' },
    below: { 'below-right': 'model' },
  });
});

/** The rows a composer can have over, in and under its field, in a new task and in a conversation. */
const DRAFTS = {
  'its own look': { preset: 'two' },
  'one line': { preset: 'basic' },
  'the branch below': {
    places: { 'island-start': [['project', 'route']], 'composer-left': [['model']], 'below-left': [['branch']] },
  },
  'all in the field': { places: { 'composer-left': [['project', 'route', 'branch', 'model']] } },
  'all over the field': { places: { 'island-start': [['project', 'route', 'branch', 'model']] } },
};
const PHONE_TALKS = {
  'its own look': { untouched: true },
  'the earlier Simple style': { untouched: true, style: 'simple' },
};
const TALKS = {
  'two rows': { preset: 'two' },
  'one line': { preset: 'detail' },
  'the model in the field alone': { places: { 'composer-left': [['model']] } },
  'nothing at all': { places: {} },
};

for (const [where, phone, talks, rooms] of [
  ['a phone', { width: 360, height: 760 }, { ...PHONE_TALKS, ...TALKS }, { 'full width': {} }],
  ['a PC', undefined, TALKS, { wide: {}, narrow: { width: 400 }, 'beside the side panel': { panel: true } }],
])
  test(`the first message on ${where} moves the field neither way, whichever has more rows`, async (t) => {
    const page = await dockPage(t, { phone });
    await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'no-preference' }]);
    const looks = Object.entries(talks).flatMap(([talkName, talk]) =>
      Object.entries(DRAFTS).flatMap(([draftName, draft]) =>
        Object.entries(rooms).map(([roomName, room]) => [
          `${draftName}, then ${talkName}, ${roomName}`,
          draft,
          talk,
          room,
        ])
      )
    );
    for (const [name, draft, talk, room] of looks) {
      await show(page, { ...room, ...talk });
      await show(page, { ...room, draft: true, ...draft });
      const { sent, back, afresh, ahead } = await page.evaluate(async (own) => {
        const lineOf = () => {
          const field = document.querySelector('#root form.composer textarea');
          return field.getBoundingClientRect().top + Number.parseFloat(getComputedStyle(field).paddingTop);
        };
        const before = lineOf();
        const ahead = document.querySelectorAll('#root .composer-room-ahead').length;
        window.firstSend();
        const sent = [Math.round(lineOf() - before)];
        for (let frames = 0; frames < 30; frames += 1) {
          await new Promise(requestAnimationFrame);
          sent.push(Math.round(lineOf() - before));
        }
        window.setActive(false);
        window.setActive(true);
        const dock = document.querySelector('#root .composer-region');
        await Promise.all(dock.getAnimations().map(({ finished }) => finished));
        const back = lineOf();
        await window.reshow(own);
        return { sent: [...new Set(sent)], back, afresh: lineOf(), ahead };
      }, room);
      assert.deepEqual(sent, [0], name);
      if (room.panel) assert.equal(ahead, 0, `${name}: no room for what the panel shows`);
      assert.ok(Math.abs(back - afresh) < 1, `${name}: what it kept is gone once it was off the screen`);
    }
  });

test('a conversation opened from a new task keeps nothing of it', async (t) => {
  const page = await dockPage(t, { phone: { width: 360, height: 760 } });
  await show(page, { untouched: true, style: 'simple' });
  await show(page, { draft: true, ...DRAFTS['the branch below'] });
  const room = await page.evaluate(async () => {
    const foot = () =>
      window.innerHeight - document.querySelector('#root form.composer').getBoundingClientRect().bottom;
    window.openAnother();
    const opened = foot();
    await window.reshow({});
    return opened - foot();
  });
  assert.equal(room, 0);
});
