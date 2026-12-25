import assert from 'node:assert/strict';
import test from 'node:test';
import {
  attach,
  attached,
  collect,
  generate,
  modelShown,
  moveBack,
  moveOut,
  openCore,
  pickModel,
  PROMPT,
  prompt,
  showMain,
  standing,
  tilesBecome,
} from '../test-support/studio-windows.mjs';

test('a run goes on through the move out and back: asked for once, shown once, its picture kept with its inputs', async (t) => {
  let answer = () => {};
  const core = await openCore(t, {
    answerStart: () =>
      new Promise((resolve) => {
        answer = resolve;
      }),
  });
  const main = await showMain(core);
  await main.type(PROMPT, 'a red lantern');
  await attach(main, 'lantern.svg', 'red');
  await generate(main);
  await core.asked;

  // The start is unanswered as the Studio leaves; it answers while the state is gathered.
  const asked = collect(main);
  setTimeout(() => answer(), 150);
  const handover = await asked;
  assert.equal(handover.studio.jobs.length, 1);
  assert.equal(handover.studio.jobs[0].request.references.length, 1, 'the run can be asked for again as it was');
  assert.equal('url' in handover.studio.jobs[0].request.references[0], false, 'each picture crosses once');
  const apart = await moveOut(core, main, handover);
  await tilesBecome(apart, ['run-1']);

  await moveBack(core, apart, main);
  await tilesBecome(main, ['run-1']);
  await core.finish('run-1');
  await tilesBecome(main, ['run-1-made']);
  assert.equal(core.starts.length, 1);
  await main.waitForFunction(async () => (await window.references('run-1-made'))?.length === 1);
});

test('a start that answers after the Studio left still shows once where it stands, and its inputs with it', async (t) => {
  let answer = () => {};
  const core = await openCore(t, {
    answerStart: () =>
      new Promise((resolve) => {
        answer = resolve;
      }),
  });
  const main = await showMain(core);
  await main.type(PROMPT, 'a slow boat');
  await generate(main);
  await core.asked;
  const handover = await collect(main);
  const apart = await moveOut(core, main, handover);
  answer();
  await tilesBecome(apart, ['run-1']);
  await apart.waitForFunction(async () => (await window.collect()).studio.jobs[0]?.request?.prompt === 'a slow boat');
  await core.finish('run-1');
  await tilesBecome(apart, ['run-1-made']);
  assert.equal(core.starts.length, 1);
});

/** A start the core holds, before its run exists or its answer after that, until `release`. */
const heldStart = (hold) => {
  const { promise, resolve } = Promise.withResolvers();
  return { [hold]: () => promise, release: resolve };
};
const inputsKept = (page) =>
  page.waitForFunction(async () => (await window.references('run-1-made'))?.length === 1, { polling: 50 });

for (const [when, hold] of [
  ['before its run exists', 'beforeRun'],
  ['with its run under way', 'answerStart'],
]) {
  test(`a start still on its way ${when} keeps its inputs, answered while the new window loads`, async (t) => {
    const { release, ...held } = heldStart(hold);
    const core = await openCore(t, held);
    const main = await showMain(core);
    await main.type(PROMPT, 'a slow boat');
    await attach(main, 'boat.svg', 'red');
    await generate(main);
    await core.asked;
    const handover = await collect(main);
    await main.evaluate(() => window.showNothing());
    release();
    await core.answered;
    const apart = await moveOut(core, main, handover);
    await tilesBecome(apart, ['run-1']);
    const { request } = (await collect(apart)).studio.jobs[0];
    assert.equal(request?.prompt, 'a slow boat');
    assert.equal(request.references.length, 1);
    await core.finish('run-1');
    await tilesBecome(apart, ['run-1-made']);
    await inputsKept(apart);
    assert.equal(core.starts.length, 1);
  });

  test(`a start still on its way ${when} keeps its inputs, answered after its window ended`, async (t) => {
    const { release, ...held } = heldStart(hold);
    const core = await openCore(t, held);
    const main = await showMain(core);
    const apart = await moveOut(core, main, await collect(main));
    await apart.type(PROMPT, 'a slow boat');
    await attach(apart, 'boat.svg', 'red');
    await generate(apart);
    await core.asked;
    await moveBack(core, apart, main);
    release();
    await tilesBecome(main, ['run-1']);
    const { request } = (await collect(main)).studio.jobs[0];
    assert.equal(request?.prompt, 'a slow boat');
    assert.equal(request.references.length, 1);
    await core.finish('run-1');
    await tilesBecome(main, ['run-1-made']);
    await inputsKept(main);
    assert.equal(core.starts.length, 1);
  });
}

/** Asks for a picture of `words` made from one picture of `color`. */
const press = async (page, words, color) => {
  await page.$eval(PROMPT, (field) => field.select());
  await page.type(PROMPT, words);
  await page.$$eval('.studio-ref-remove', (buttons) => {
    for (const button of buttons) button.click();
  });
  await page.waitForFunction(() => !document.querySelector('.studio-ref-open'), { polling: 50 });
  await attach(page, `${color}.svg`, color);
  await generate(page);
};
const pictureOf = (reference) => Buffer.from(reference.base64, 'base64').toString();

test('a start refused after its window ended is told where the Studio is, and is waited for no more', async (t) => {
  const refusal = Promise.withResolvers();
  const core = await openCore(t, { beforeRun: (number) => (number === 1 ? refusal.promise : undefined) });
  const main = await showMain(core);
  const apart = await moveOut(core, main, await collect(main));
  await press(apart, 'a slow boat', 'red');
  await core.asked;
  await moveBack(core, apart, main);
  refusal.reject(new Error('No credits are left for this boat'));
  await main.waitForFunction(() => document.body.textContent.includes('No credits are left for this boat'), {
    polling: 50,
  });
  assert.deepEqual((await collect(main)).studio.asked, []);
});

test('two starts with the same words keep their own pictures, whichever answers first', async (t) => {
  const first = Promise.withResolvers();
  const core = await openCore(t, { beforeRun: (number) => (number === 1 ? first.promise : undefined) });
  const main = await showMain(core);
  await press(main, 'a slow boat', 'red');
  await core.asked;
  const apart = await moveOut(core, main, await collect(main));
  await press(apart, 'a slow boat', 'blue');
  await tilesBecome(apart, ['run-2']);
  assert.equal((await collect(apart)).studio.asked.length, 1, 'the first start is still waited for');
  first.resolve();
  await tilesBecome(apart, ['run-1', 'run-2']);
  const { jobs } = (await collect(apart)).studio;
  const inputs = Object.fromEntries(jobs.map(({ id, request }) => [id, pictureOf(request.references[0])]));
  assert.match(inputs['run-1'], /fill="red"/);
  assert.match(inputs['run-2'], /fill="blue"/);
});

test('a start whose model the core runs as another one keeps its inputs', async (t) => {
  const { release, ...held } = heldStart('beforeRun');
  const core = await openCore(t, { ...held, modelOf: (model) => `${model}-upscale` });
  const main = await showMain(core);
  const apart = await moveOut(core, main, await collect(main));
  await press(apart, 'a slow boat', 'red');
  await core.asked;
  await moveBack(core, apart, main);
  release();
  await tilesBecome(main, ['run-1']);
  await main.waitForFunction(async () => (await window.collect()).studio.jobs[0]?.request, { polling: 50 });
  await core.finish('run-1');
  await tilesBecome(main, ['run-1-made']);
  await inputsKept(main);
});

test('a window that loads again goes on from what it had last, not from what it first came with', async (t) => {
  const core = await openCore(t, { works: 2 });
  const main = await showMain(core);
  await main.type(PROMPT, 'first words');
  await attach(main, 'one.svg', 'red');
  const handover = await collect(main);
  const apart = await moveOut(core, main, handover);
  await apart.type(PROMPT, ', then more');
  await attach(apart, 'two.svg', 'blue');
  await pickModel(apart, 'Fine model');
  const last = async (page) => {
    await page.waitForFunction(() => document.querySelectorAll('.studio-ref-open').length === 2, { polling: 50 });
    assert.equal(await prompt(page), 'first words, then more');
    assert.match(await modelShown(page), /Fine model/);
  };
  await last(apart);
  await apart.reload();
  await apart.addScriptTag({ content: core.script });
  await apart.evaluate((handover) => window.showSurface(handover), handover);
  await standing(apart);
  await last(apart);

  // The window ended by itself: the main one is given the first handover again.
  await core.end(apart);
  await main.evaluate((handover) => {
    window.restore(handover);
    window.showPane();
  }, handover);
  await standing(main);
  await last(main);
});

test('an unsent prompt, its files, the chosen model and the place in the gallery come through both moves', async (t) => {
  const core = await openCore(t, { works: 60 });
  const main = await showMain(core);
  await pickModel(main, 'Fine model');
  await main.type(PROMPT, 'not sent yet');
  await attach(main, 'one.svg', 'red');
  await attach(main, 'two.svg', 'blue');
  await main.waitForFunction(() => document.querySelectorAll('.studio-tile').length >= 20);
  const place = (page) =>
    page.$eval('.studio-results', (results) => {
      const top = results.getBoundingClientRect().top;
      const first = [...results.querySelectorAll('.studio-tile')].find(
        (tile) => tile.getBoundingClientRect().bottom > top
      );
      return { id: first.dataset.studioAssetId, offset: Math.round(first.getBoundingClientRect().top - top) };
    });
  await main.$eval('.studio-results', (results) => {
    results.scrollTop = 700;
  });
  const before = await place(main);
  assert.notEqual(before.id, 'work-0');

  const apart = await moveOut(core, main, await collect(main), { width: 920, height: 680 });
  const check = async (page) => {
    await page.waitForFunction((id) => document.querySelector(`[data-studio-asset-id="${id}"]`), {}, before.id);
    assert.equal(await prompt(page), 'not sent yet');
    assert.equal(await attached(page), 2);
    assert.match(await modelShown(page), /Fine model/, "the core's default does not take the choice's place");
  };
  await check(apart);
  assert.deepEqual(await place(apart), before);
  await apart.type(PROMPT, ', then more');
  await moveBack(core, apart, main);
  assert.equal(await prompt(main), 'not sent yet, then more');
  assert.equal(await attached(main), 2);
  assert.match(await modelShown(main), /Fine model/);
  assert.equal((await place(main)).id, before.id);
  assert.equal(core.starts.length, 0);
});

test('the opened picture and an edit in progress come along', async (t) => {
  const core = await openCore(t, { works: 3 });
  const main = await showMain(core);
  await main.waitForSelector('[data-studio-asset-id="work-1"] .studio-tile-open');
  await main.$eval('[data-studio-asset-id="work-1"] .studio-tile-open', (button) => button.click());
  await main.waitForSelector('.studio-detail-edit');
  await main.evaluate(() => {
    [...document.querySelectorAll('.studio-detail-edit')].find((button) => /area/i.test(button.textContent)).click();
  });
  const canvas = await main.waitForSelector('.studio-paint canvas');
  const box = await canvas.boundingBox();
  await main.mouse.move(box.x + 40, box.y + 40);
  await main.mouse.down();
  await main.mouse.move(box.x + 120, box.y + 80, { steps: 4 });
  await main.mouse.up();
  await main.type('.studio-paint-prompt', 'make it blue');
  const ink = (page) =>
    page.$eval('.studio-paint canvas', (canvas) => {
      const { data } = canvas.getContext('2d').getImageData(0, 0, canvas.width, canvas.height);
      return data.reduce((sum, value, index) => sum + (index % 4 === 3 && value ? 1 : 0), 0);
    });
  const painted = await ink(main);
  assert.ok(painted > 0);

  const apart = await moveOut(core, main, await collect(main));
  const check = async (page) => {
    await page.waitForFunction(() => !document.querySelector('.studio-paint-go')?.disabled);
    await page.waitForSelector('.studio-paint canvas');
    assert.equal(await page.$eval('.studio-paint-prompt', (field) => field.value), 'make it blue');
    assert.equal(await ink(page), painted);
  };
  await check(apart);
  await moveBack(core, apart, main);
  await check(main);
  await main.$eval('.studio-paint .studio-detail-close', (button) => button.click());
  await main.waitForSelector('.studio-detail:not(.studio-paint)');
  assert.equal(core.starts.length, 0);
});

test('two windows change the boards and the files used lately without losing what the other did', async (t) => {
  const core = await openCore(t, { works: 2 });
  const main = await showMain(core);
  const apart = await core.openWindow({ apart: true });
  await apart.evaluate(() => window.showSurface({}));
  await standing(apart);
  await tilesBecome(apart, ['work-0', 'work-1']);
  await Promise.all([
    main.evaluate(() => window.createBoard('Lanterns')),
    apart.evaluate(() => window.createBoard('Boats')),
  ]);
  await apart.waitForFunction(() => {
    const list = document.querySelector('.studio-window .sidebar')?.textContent ?? '';
    return list.includes('Lanterns') && list.includes('Boats');
  });
  await Promise.all([attach(main, 'one.svg', 'red'), attach(apart, 'two.svg', 'blue')]);
  await main.waitForFunction(async () => (await window.recent()).length === 2, { polling: 50 });
});

test('the window shows its list at the left at the full height, at its first size and its least', async (t) => {
  const core = await openCore(t, { works: 6 });
  for (const [width, height] of [
    [920, 680],
    [680, 520],
  ]) {
    const page = await core.openWindow({ apart: true, width, height });
    await page.evaluate(() => window.showSurface({}));
    await standing(page);
    await tilesBecome(page, ['work-0', 'work-1', 'work-2', 'work-3', 'work-4', 'work-5']);
    const { list, pane, composer } = await page.evaluate(() => {
      const box = (selector) => document.querySelector(selector).getBoundingClientRect().toJSON();
      return {
        list: box('.studio-window .sidebar'),
        pane: box('.studio-window .pane-cell'),
        composer: box('.studio-composer'),
      };
    });
    assert.ok(list.left < 5 && list.height > height - 10, `the list fills the left: ${JSON.stringify(list)}`);
    assert.ok(pane.left >= list.right - 1 && pane.right <= width, `${width}: ${JSON.stringify({ list, pane })}`);
    assert.ok(composer.left >= pane.left && composer.right <= pane.right && composer.bottom <= height);
    await core.end(page);
  }
});
