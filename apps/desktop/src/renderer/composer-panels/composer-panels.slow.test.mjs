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
const pressItem = async (page, id) => {
  const button = await page.evaluateHandle(
    (item) =>
      [...document.querySelectorAll(`[data-item="${item}"] button`)].find((each) => each.getClientRects().length > 0),
    id
  );
  await button.click();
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

test('one panel is open at a time, whoever opens the next, and an Escape under it does not stop the turn', async (t) => {
  const page = await dockPage(t);
  await show(page, { places: { ...REST, 'below-left': [['project', 'tokens', 'speed', 'shells', 'usage']] } });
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
    ['tokens', 'usage'],
    ['speed', 'usage'],
    ['shells', 'shells'],
    ['usage', 'usage'],
  ]) {
    await pressItem(page, id);
    assert.deepEqual(await at(), { panels: [panel], pressed: [id] }, id);
  }
  await page.evaluate(() => {
    window.escapes = 0;
    document.querySelector('form.composer textarea').addEventListener('keydown', (event) => {
      if (event.key === 'Escape') window.escapes += 1;
    });
  });
  await page.focus('form.composer textarea');
  await page.keyboard.press('Escape');
  await settled(page);
  assert.deepEqual(await at(), { panels: [], pressed: [] });
  await page.keyboard.press('Escape');
  assert.equal(await page.evaluate(() => window.escapes), 1, 'only the one with nothing open is the draft’s');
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
  assert.equal(await focused(), 'project');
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

test('the phone’s own look opens the usage panel from its line, in the island’s place', async (t) => {
  const page = await dockPage(t, { phone: { width: 390, height: 760 } });
  await show(page, { untouched: true });
  const rest = await read(page);
  await page.tap('.composer-model-line .composer-usage-readout');
  await settled(page);
  const { open, heads, gap, dock } = await read(page);
  assert.deepEqual({ open, heads, gap, dock }, { open: 'Usage', heads: 1, gap: 12, dock: rest.dock });
  await page.tap(CLOSE);
  await settled(page);
  assert.equal((await read(page)).open, '');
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
