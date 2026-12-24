// The user's layout around a PC's composer, drawn by the whole dock in Chrome: places, folding, a new task's pickers.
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

test("a new task's pickers stand where the layout has them, the rest at the start of below left, and none hides", async (t) => {
  const page = await dockPage(t);
  assert.deepEqual(await show(page, { draft: true }), {
    island: { 'island-mid': '[branch]' },
    below: { 'below-left': 'project', 'below-right': 'route | model context' },
  });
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
  await show(page, { draft: true, workflows: 2 });
  const narrow = await page.evaluate(async () => {
    await window.resize(210);
    return window.read();
  });
  assert.deepEqual(narrow, {
    island: { 'island-mid': '[branch]' },
    below: { 'below-left': 'project', 'below-right': 'route' },
  });
});

test("the workflow's name shows from the second workflow on, in every preset and a new task's picker alike", async (t) => {
  const page = await dockPage(t);
  const label = () => page.$eval('[data-item="route"] .composer-route-label', (node) => node.innerText.trim());
  const own = { 'composer-left': [['route']] };
  for (const scene of [{ preset: 'detail' }, { preset: 'two' }, { places: own }]) {
    for (const [workflows, words] of [
      [1, 'Swarm'],
      [2, 'Default · Swarm'],
      [3, 'Default · Swarm'],
    ]) {
      for (const draft of [false, true]) {
        await show(page, { ...scene, workflows, draft });
        assert.equal(await label(), words, JSON.stringify({ ...scene, workflows, draft }));
      }
    }
  }
  // These two leave the route out, so a new task alone shows it.
  for (const preset of ['simple', 'basic']) {
    await show(page, { preset, workflows: 2, draft: true });
    assert.equal(await label(), 'Default · Swarm', preset);
  }
  await page.click('[data-item="route"] .composer-route-label');
  assert.deepEqual(
    await page.$$eval('.composer-route-choices [role="group"]', (groups) =>
      groups.map((group) => group.getAttribute('aria-label'))
    ),
    ['Workflow', 'Delegation mode'],
    'the picker offers both'
  );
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

test('typing and a streamed speed read no box of the zones', async (t) => {
  const page = await dockPage(t);
  await show(page, {});
  await page.focus('form.composer textarea');
  const reads = await page.evaluate(() => {
    window.zoneReads = 0;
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
});
