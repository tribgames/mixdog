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
