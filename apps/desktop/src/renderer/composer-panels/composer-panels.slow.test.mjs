// The panels the composer's elements open over the island, pressed in the whole dock in Chrome.
import assert from 'node:assert/strict';
import test from 'node:test';
import { dockPage, show } from '../test-support/composer-dock-page.mjs';

/** One of each zone's places that an element can be pressed in, and what else stands in the composer. */
const PLACES = {
  'island-start': [['project'], ['tokens']],
  'island-mid': [['project', 'goal']],
  'island-end': [['project']],
  'composer-left': [['project']],
  'below-left': [['project']],
};
const CLOSE = '.composer-island-panel[data-panel] .composer-island-close';
const REST = { 'below-right': [['model']] };

const read = (page) =>
  page.evaluate(() => {
    const island = document.querySelector('.composer-island');
    const panel = document.querySelector('.composer-island-panel[data-panel]');
    const form = document.querySelector('form.composer').getBoundingClientRect();
    const draft = document.querySelector('form.composer textarea');
    return {
      open: panel?.checkVisibility({ visibilityProperty: true }) ? panel.getAttribute('aria-label') : '',
      heads: [...document.querySelectorAll('.composer-island-phead')].filter((head) =>
        head.checkVisibility({ visibilityProperty: true })
      ).length,
      gap: panel ? Math.round(form.top - island.getBoundingClientRect().bottom) : null,
      dock: document.querySelector('.composer-region').getBoundingClientRect().height,
      draft: draft.value,
      focus: document.activeElement === draft,
    };
  });
const settled = (page) => page.evaluate(() => window.settled());
const pressItem = async (page, id, how = 'click') => {
  const button = await page.evaluateHandle(
    (item) =>
      [...document.querySelectorAll(`[data-item="${item}"] button`)].find((each) => each.getClientRects().length > 0),
    id
  );
  await button[how]();
  await settled(page);
};

test('an element opens its panel over the island from every zone, and the draft and the dock stay as they were', async (t) => {
  const page = await dockPage(t);
  for (const [place, capsules] of Object.entries(PLACES)) {
    await show(page, { places: { ...REST, [place]: capsules } });
    await page.click('form.composer textarea');
    await page.keyboard.type('a draft');
    await settled(page);
    const rest = await read(page);
    assert.deepEqual({ ...rest, dock: 0 }, { open: '', heads: 0, gap: null, dock: 0, draft: 'a draft', focus: true });
    const opened = { ...rest, open: 'Project', heads: 1, gap: 12 };

    await pressItem(page, 'project');
    assert.deepEqual(await read(page), opened, `${place}: a press opens it`);
    await page.keyboard.press('Escape');
    await settled(page);
    assert.deepEqual(await read(page), rest, `${place}: Escape closes it and leaves the draft`);

    await pressItem(page, 'project');
    await page.mouse.click(4, 4);
    await settled(page);
    assert.equal((await read(page)).open, '', `${place}: a press outside closes it`);

    await page.click('form.composer textarea');
    await pressItem(page, 'project');
    if (place.startsWith('island')) await page.click(CLOSE);
    else await pressItem(page, 'project');
    await settled(page);
    assert.deepEqual(await read(page), rest, `${place}: its close or a second press closes it`);
    await page.evaluate(() => {
      const draft = document.querySelector('form.composer textarea');
      draft.select();
      document.execCommand('delete');
    });
  }
});

/** A canvas beside the composer, which has the focus; the answer presses into it. */
async function canvasBeside(page) {
  await page.evaluate(() => {
    const frame = document.createElement('iframe');
    Object.assign(frame, { id: 'canvas', srcdoc: '<p>A page</p>' });
    frame.setAttribute('sandbox', 'allow-scripts');
    frame.style.cssText = 'position:fixed;top:0;left:900px;width:200px;height:120px';
    document.body.append(frame);
    return new Promise((resolve) => frame.addEventListener('load', resolve, { once: true }));
  });
  const pressFrame = () => page.mouse.click(1000, 60);
  await pressFrame();
  assert.equal(await page.evaluate(() => document.activeElement.id), 'canvas');
  return pressFrame;
}

test('a press inside a page’s frame closes a panel and the model menu, though the frame had the focus before', async (t) => {
  const page = await dockPage(t);
  await show(page, { places: { ...REST, 'below-left': [['project', 'goal']] } });
  const pressFrame = await canvasBeside(page);
  await pressItem(page, 'project');
  assert.equal((await read(page)).open, 'Project');
  await pressFrame();
  await page.waitForFunction(() => !document.querySelector('.composer-island-panel[data-panel]'));

  await pressItem(page, 'goal');
  const drawer = () => page.evaluate(() => document.querySelector('.session-goal-drawer').getAttribute('aria-hidden'));
  assert.equal(await drawer(), 'false');
  await pressFrame();
  await page.waitForFunction(
    () => document.querySelector('.session-goal-drawer')?.getAttribute('aria-hidden') !== 'false'
  );

  await pressItem(page, 'model');
  await page.waitForSelector('.route-sheet');
  await pressFrame();
  await page.waitForFunction(() => !document.querySelector('.route-sheet'));
});

test('a press inside a page’s frame closes a new task’s project, workflow and delegation menus, and keeps the focus', async (t) => {
  const page = await dockPage(t);
  await show(page, { draft: true, workflows: 2, places: { ...REST, 'below-left': [['project', 'route']] } });
  const pressFrame = await canvasBeside(page);
  const pickers = await page.$$('.composer-model-line .mx-select-trigger');
  assert.equal(pickers.length, 3);
  for (const picker of pickers) {
    await picker.click();
    await page.waitForSelector('.mx-menu[role="listbox"]');
    await settled(page);
    await pressFrame();
    await page.waitForFunction(() => !document.querySelector('.mx-menu[role="listbox"]'));
    assert.equal(await page.evaluate(() => document.activeElement.id), 'canvas');
  }
});

test('one panel is open at a time, whoever opens the next, and an Escape under it does not stop the turn', async (t) => {
  const page = await dockPage(t);
  await show(page, { places: { ...REST, 'below-left': [['project', 'usage:claude', 'shells', 'usage']] } });
  const at = () =>
    page.evaluate(() => ({
      panels: [...document.querySelectorAll('.composer-island .composer-island-panel')]
        .filter((panel) => panel.checkVisibility())
        .map((panel) => panel.dataset.panel ?? 'shells'),
      pressed: [...document.querySelectorAll('.composer-zone [aria-expanded="true"]')]
        .filter((button) => button.checkVisibility())
        .map((button) => button.closest('[data-item]').dataset.item),
    }));
  for (const [id, panel] of [
    ['project', 'project'],
    ['usage:claude', 'usage'],
    ['usage', 'usage'],
    ['shells', 'shells'],
    ['usage', 'usage'],
  ]) {
    await pressItem(page, id);
    assert.deepEqual(await at(), { panels: [panel], pressed: [id] }, id);
  }
  await page.focus('form.composer textarea');
  await page.keyboard.press('Escape');
  await settled(page);
  assert.deepEqual(await at(), { panels: [], pressed: [] });
  assert.equal(await page.evaluate(() => window.stops), 0);
  await page.keyboard.press('Escape');
  assert.equal(await page.evaluate(() => window.stops), 1, 'only the one with nothing open is the draft’s');
});

test('a keyboard goes into the panel it opens and comes back to the element', async (t) => {
  const page = await dockPage(t);
  await show(page, { places: { ...REST, 'island-end': [['project']] } });
  await page.focus('[data-item="project"] .composer-words button');
  await page.keyboard.press('Enter');
  await settled(page);
  const focused = () =>
    page.evaluate(
      () => document.activeElement.dataset.panel ?? document.activeElement.closest('[data-item]')?.dataset.item
    );
  const inPanel = await page.evaluate(() => document.activeElement.matches('.composer-island-panel[data-panel]'));
  assert.ok(inPanel);
  await page.keyboard.press('Tab');
  assert.ok(await page.evaluate(() => document.activeElement.matches('.composer-island-close')));
  await page.keyboard.press('Enter');
  await settled(page);
  assert.equal(await focused(page), 'project');
});

test('a new task and a phone open theirs over an island of nothing, which takes no room for it', async (t) => {
  const phone = { width: 390, height: 760 };
  for (const [page, scene, id] of [
    [await dockPage(t), { draft: true, places: { ...REST, 'composer-left': [['usage']] } }, 'usage'],
    [await dockPage(t, { phone }), { places: { ...REST, 'below-left': [['usage']] } }, 'usage'],
  ]) {
    await show(page, scene);
    const rest = await read(page);
    await pressItem(page, id);
    assert.deepEqual(
      { ...(await read(page)), focus: false },
      { ...rest, open: 'Usage', heads: 1, gap: 12, focus: false }
    );
    await pressItem(page, id);
    assert.deepEqual({ ...(await read(page)), focus: false }, { ...rest, focus: false });
  }
});

test('the tokens, the speed, the cache hit and the cost open the usage window from every zone, by mouse, finger and key', async (t) => {
  const [pc, phone] = [await dockPage(t), await dockPage(t, { phone: { width: 412, height: 915 } })];
  const figures = [
    ['tokens', 'speed'],
    ['cache', 'cost'],
  ];
  const zones = ['island-start', 'island-mid', 'island-end', 'composer-left', 'below-left'];
  const opensWindow = async (page, press, what) => {
    const opens = () => page.evaluate(() => window.usageOpens);
    const before = await opens();
    await press();
    assert.deepEqual([(await opens()) - before, (await read(page)).open], [1, ''], what);
  };
  for (const page of [pc, phone]) {
    for (const [place, ids] of zones.flatMap((zone) => figures.map((pair) => [zone, pair]))) {
      await show(page, { cost: true, places: { [place]: [ids] } });
      for (const id of ids) {
        if (page === phone) {
          await opensWindow(phone, () => pressItem(phone, id, 'tap'), `phone ${place} ${id}`);
          continue;
        }
        await opensWindow(pc, () => pressItem(pc, id), `PC ${place} ${id}`);
        for (const key of ['Enter', 'Space'])
          await opensWindow(pc, () => enter(pc, id, key), `PC ${place} ${id}, ${key}`);
      }
    }
  }

  await show(pc, { places: { ...REST, 'below-left': [['project', 'tokens']] } });
  await pressItem(pc, 'project');
  assert.equal((await read(pc)).open, 'Project');
  await opensWindow(pc, () => pressItem(pc, 'tokens'), 'a press outside a panel closes it');
  await show(pc, { approval: true, places: { ...REST, 'below-left': [['tokens']] } });
  await opensWindow(pc, () => pressItem(pc, 'tokens'), 'while an approval waits');

  await show(phone, { untouched: true });
  await phone.evaluate(() => window.localStorage.setItem('mixdog.desktop.usage-surface-mode.v1', 'quota'));
  const pressLine = async () => {
    await phone.tap('.composer-model-line .composer-usage-readout');
    await settled(phone);
  };
  await opensWindow(phone, pressLine, 'the phone’s own line');
  const mode = await phone.evaluate(() => window.localStorage.getItem('mixdog.desktop.usage-surface-mode.v1'));
  assert.equal(mode, 'tokens');
});

test('the model and the workflow open their menus upward from the island', async (t) => {
  const page = await dockPage(t);
  await show(page, { workflows: 2, places: { 'island-start': [['model']], 'island-end': [['route']] } });
  for (const [id, menu] of [
    ['model', '.route-sheet'],
    ['route', '.composer-route-choices'],
  ]) {
    await pressItem(page, id);
    await page.waitForSelector(menu);
    const over = await page.evaluate(
      (item, selector) => {
        const button = document.querySelector(`[data-item="${item}"] button`).getBoundingClientRect();
        const box = document.querySelector(selector).getBoundingClientRect();
        return box.bottom <= button.top + 1 && box.top >= 0;
      },
      id,
      menu
    );
    assert.ok(over, id);
    await page.keyboard.press('Escape');
    await page.waitForFunction((selector) => !document.querySelector(selector), {}, menu);
  }
});

test('one Escape closes what stands on top alone: a palette or a menu first, the panel under it after', async (t) => {
  const page = await dockPage(t);
  await show(page, { workflows: 2, places: { ...REST, 'below-left': [['project', 'route']] } });
  const at = async () => ({
    panel: (await read(page)).open,
    palette: await page.evaluate(() => document.querySelector('form.composer').dataset.composerPaletteOpen === 'true'),
    menu: await page.evaluate(() => document.querySelector('.route-sheet, .composer-route-choices') !== null),
    stops: await page.evaluate(() => window.stops),
  });
  const under = { panel: 'Project', palette: false, menu: false, stops: 0 };
  const pressEscape = async () => {
    await page.keyboard.press('Escape');
    await settled(page);
  };
  await pressItem(page, 'project');
  await page.focus('form.composer textarea');
  for (const sign of ['/', '@', '$']) {
    await page.keyboard.type(sign);
    await page.waitForSelector('form.composer[data-composer-palette-open]');
    assert.deepEqual(await at(), { ...under, palette: true }, sign);
    await pressEscape();
    assert.deepEqual(await at(), under, `${sign}: only the palette`);
    await page.keyboard.press('Backspace');
  }
  await page.focus('[data-item="route"] button');
  await page.keyboard.press('Enter');
  await page.waitForSelector('.composer-route-choices');
  await pressEscape();
  assert.deepEqual(await at(), under, 'only the menu of workflows');
  await page.evaluate(() => window.requestModel());
  await page.waitForSelector('.route-sheet');
  await pressEscape();
  assert.deepEqual(await at(), { ...under, menu: true }, 'only the list of models, over its sheet');
  await pressEscape();
  await page.waitForFunction(() => !document.querySelector('.route-sheet'));
  assert.deepEqual(await at(), under, 'only the sheet');
  await page.focus('form.composer textarea');
  await pressEscape();
  assert.deepEqual(await at(), { ...under, panel: '' });
});

test('a question or an approval that arrives closes the panel over it, and none comes back once it is answered', async (t) => {
  const page = await dockPage(t);
  await show(page, { places: { ...REST, 'below-left': [['project']] } });
  const at = () =>
    page.evaluate(() => ({
      panel: document.querySelector('.composer-island-panel[data-panel]') !== null,
      pressed: document.querySelectorAll('.composer-words > [data-panel-trigger][aria-expanded="true"]').length,
    }));
  const redraw = (change) => page.evaluate((next) => window.redraw(next), change);
  const open = { panel: true, pressed: 1 };
  const closed = { panel: false, pressed: 0 };
  await pressItem(page, 'project');
  assert.deepEqual(await at(), open);
  await redraw({ question: 'q1' });
  assert.deepEqual(await at(), closed, 'a question');
  await pressItem(page, 'project');
  assert.deepEqual(await at(), open, 'one may be opened while it waits');
  await redraw({ question: 'q2' });
  assert.deepEqual(await at(), closed, 'the next question');

  await pressItem(page, 'project');
  await redraw({ question: '', approval: true });
  assert.deepEqual(await at(), closed, 'an approval');
  await pressItem(page, 'project');
  assert.deepEqual(await at(), closed, 'nothing opens under its card');
  await redraw({ approval: false });
  assert.deepEqual(await at(), closed, 'answered');
});

test('the context ring opens its panel alone, wherever it stands: every zone, a bot’s chat, the phone and its own look', async (t) => {
  const phone = { width: 390, height: 760 };
  const [pc, mobile] = [await dockPage(t), await dockPage(t, { phone })];
  const scenes = [
    ...['island-start', 'island-mid', 'island-end', 'composer-left', 'below-left'].map((place) => [
      pc,
      { places: { ...REST, [place]: [['context']] } },
    ]),
    [pc, { chat: true, places: { ...REST, 'below-left': [['context']] } }],
    [mobile, { places: { ...REST, 'below-left': [['context']] } }],
    [mobile, { untouched: true }],
    [mobile, { untouched: true, chat: true }],
  ];
  for (const [page, scene] of scenes) {
    await show(page, scene);
    const ring = await page.evaluateHandle(() =>
      [...document.querySelectorAll('.session-context-indicator button')].find((each) => each.getClientRects().length)
    );
    await ring.click();
    await settled(page);
    const { open, heads } = await read(page);
    const cards = await page.evaluate(() => document.querySelectorAll('.session-context-popover').length);
    assert.deepEqual({ open, heads, cards }, { open: 'Context', heads: 1, cards: 0 }, JSON.stringify(scene));
  }
});

test('a panel goes with an element that has nothing left to tell', async (t) => {
  const page = await dockPage(t);
  await show(page, { places: { ...REST, 'below-left': [['usage']] } });
  await pressItem(page, 'usage');
  assert.equal((await read(page)).open, 'Usage');
  await page.evaluate(async () => {
    window.offerUsage(false);
    await window.settled();
  });
  assert.equal((await read(page)).open, '', 'a provider without usage');
});

test('a panel goes with an element its zone has no room left for', async (t) => {
  const page = await dockPage(t);
  for (const place of ['island-end', 'composer-left', 'below-left']) {
    const ids = ['usage', 'project', 'agents', 'shells', 'goal', 'branch'];
    await show(page, { width: 768, places: { ...REST, [place]: [ids] } });
    await pressItem(page, 'usage');
    assert.equal((await read(page)).open, 'Usage', place);
    await page.evaluate(() => window.resize(190));
    await settled(page);
    assert.ok(
      await page.evaluate(() => document.querySelector('[data-item="usage"]').hasAttribute('data-folded')),
      place
    );
    assert.equal((await read(page)).open, '', `${place}: folded away`);
  }
});

test('closing by mouse leaves the draft and what is being composed in it alone', async (t) => {
  const page = await dockPage(t);
  await show(page, { places: { ...REST, 'below-left': [['project']] } });
  await page.focus('form.composer textarea');
  await page.evaluate(() => {
    window.ends = 0;
    document.querySelector('form.composer textarea').addEventListener('compositionend', () => (window.ends += 1));
  });
  const client = await page.createCDPSession();
  await client.send('Input.imeSetComposition', { text: '하', selectionStart: 1, selectionEnd: 1 });
  await pressItem(page, 'project');
  await page.click(CLOSE);
  await settled(page);
  const { open, draft, focus } = await read(page);
  assert.deepEqual({ open, draft, focus }, { open: '', draft: '하', focus: true });
  assert.equal(await page.evaluate(() => window.ends), 0);
});

test('an Escape that cancels a syllable being composed leaves the panel open, the next one closes it', async (t) => {
  const page = await dockPage(t);
  await show(page, { places: { ...REST, 'below-left': [['project']] } });
  const client = await page.createCDPSession();
  const fields = {
    draft: () => page.focus('form.composer textarea'),
    'a field of the panel': () =>
      page.evaluate(() => {
        const field = document.createElement('input');
        document.querySelector('.composer-island-panel[data-panel]').append(field);
        field.focus();
      }),
  };
  for (const [name, focus] of Object.entries(fields)) {
    await pressItem(page, 'project');
    await focus();
    await client.send('Input.imeSetComposition', { text: '하', selectionStart: 1, selectionEnd: 1 });
    await page.keyboard.press('Escape');
    await settled(page);
    assert.equal((await read(page)).open, 'Project', name);
    await client.send('Input.imeSetComposition', { text: '', selectionStart: 0, selectionEnd: 0 });
    await page.keyboard.press('Escape');
    await settled(page);
    assert.equal((await read(page)).open, '', name);
  }
});

const focused = (page) =>
  page.evaluate(() => {
    const { activeElement } = document;
    const item = activeElement.closest('[data-item]')?.dataset.item ?? '';
    return { on: activeElement.tagName, item, seen: activeElement.getClientRects().length > 0 };
  });
const enter = async (page, id, key = 'Enter') => {
  await page.evaluate((item) => {
    const buttons = [...document.querySelectorAll(`[data-item="${item}"] button`)];
    buttons.find((each) => each.getClientRects().length).focus();
  }, id);
  await page.keyboard.press(key);
  await settled(page);
};

test('from inside one panel the focus goes into the next, and back to where the first took it from', async (t) => {
  const page = await dockPage(t);
  const inside = () => page.evaluate(() => document.activeElement.dataset.panel ?? '');
  for (const island of [[['goal']], []]) {
    await show(page, { places: { ...REST, 'island-mid': island, 'below-left': [['project', 'usage']] } });
    await enter(page, 'project');
    assert.equal(await inside(), 'project');
    await pressItem(page, 'usage');
    assert.equal(await inside(), 'usage', 'from inside one panel into the next');
    await page.keyboard.press('Escape');
    await settled(page);
    assert.deepEqual(
      await focused(page),
      { on: 'BUTTON', item: 'project', seen: true },
      'the button the first one opened by'
    );
  }
});

test('the focus comes back to the form the element has by then, or to the draft once it is gone', async (t) => {
  const page = await dockPage(t);
  await show(page, { width: 768, places: { ...REST, 'below-left': [['project', 'tokens', 'time']] } });
  await enter(page, 'project');
  await page.evaluate(() => window.resize(300));
  await settled(page);
  await page.keyboard.press('Escape');
  await settled(page);
  assert.deepEqual(await focused(page), { on: 'BUTTON', item: 'project', seen: true }, 'its narrower form');

  await show(page, {
    width: 768,
    places: { ...REST, 'below-left': [['usage', 'project', 'agents', 'shells', 'goal']] },
  });
  await enter(page, 'usage');
  await page.evaluate(() => window.resize(190));
  await settled(page);
  assert.deepEqual(await focused(page), { on: 'TEXTAREA', item: '', seen: true }, 'the draft, for one that is gone');
});

test('a phone turned with a panel open over nothing keeps it right above the composer', async (t) => {
  const page = await dockPage(t, { phone: { width: 390, height: 760 } });
  await show(page, { untouched: true, chat: true, quiet: true });
  await page.tap('.session-context-indicator button');
  await settled(page);
  assert.deepEqual([(await read(page)).open, (await read(page)).gap], ['Context', 12]);
  await page.setViewport({ width: 760, height: 390, isMobile: true, hasTouch: true });
  await settled(page);
  assert.deepEqual([(await read(page)).open, (await read(page)).gap], ['Context', 12]);
});
