import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import { pageAtRest } from './test-support/page-at-rest.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

const PANE = '<div class="pane-split-cell" style="flex:0.5 1 0%"><div class="pane-leaf"></div></div>';
const section = (view) =>
  `<section class="workbench-side-section" data-sectioned="true" style="flex-basis:50%">
     <div class="workbench-side-section-body">${view}</div></section>`;

/** The app's sheets over a sidebar of two combined views beside a split. */
async function workbench(t) {
  const styles = await build({
    stdin: {
      resolveDir: fileURLToPath(new URL('.', import.meta.url)),
      loader: 'css',
      contents:
        '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css"; @import "./pane-layout.css";',
    },
    outfile: 'divider-drag.css',
    bundle: true,
    write: false,
    loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' },
  });
  const page = await freshPage(t);
  await page.setViewport({ width: 1400, height: 900 });
  await page.setContent(`<!doctype html><html><body style="margin:0"><div class="app-shell"><div class="desktop-body">
    <div class="sidebar-drawer-frame"><aside class="workbench-side-panel" data-side="left" style="--workbench-side-panel-width:300px">
      <div class="workbench-side-panel-content"><div class="workbench-side-panel-body">
        ${section('<div class="sidebar session-sidebar" style="--session-sidebar-width:480px"><div class="session-sidebar-scroll"><p id="row">row</p></div><div class="session-sidebar-panels"><p id="page">row</p></div></div>')}
        ${section('<p id="other">row</p>')}
      </div></div></aside></div>
    <main class="main-panel"><div class="pane-split pane-split-row">${PANE}<div class="pane-resize-handle"></div>${PANE}</div></main>
    </div></div></body></html>`);
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  return page;
}

/** The page's fonts are in, its transitions have ended and a frame has shown what they left. */
async function atRest(page) {
  await page.evaluate(() => document.fonts.ready.then(() => undefined));
  await page.evaluate(pageAtRest);
  await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
}

/** The layouts of the page while `act` and what it started run. */
async function layoutsOf(page, act) {
  await atRest(page);
  const before = (await page.metrics()).LayoutCount;
  await act();
  await atRest(page);
  return (await page.metrics()).LayoutCount - before;
}

test('a dragged panel’s width reaches what reads it, and restyles nothing the panel holds', async (t) => {
  const page = await workbench(t);
  const read = (width) =>
    page.evaluate((panelWidth) => {
      const panel = document.querySelector('.workbench-side-panel');
      panel.style.setProperty('--workbench-side-panel-width', panelWidth);
      return {
        panel: panel.getBoundingClientRect().width,
        floors: ['.session-sidebar-scroll', '.session-sidebar-panels'].map(
          (list) => getComputedStyle(document.querySelector(list)).minWidth
        ),
        held: ['#row', '#page', '#other'].map((id) =>
          getComputedStyle(document.querySelector(id)).getPropertyValue('--workbench-side-panel-width')
        ),
      };
    }, width);
  // The sidebar's own stored width is older than the panel's.
  for (const width of [320, 360])
    assert.deepEqual(await read(`${width}px`), {
      panel: width,
      floors: [`${width - 16}px`, `${width - 8}px`],
      held: ['', '', ''],
    });
});

test('the workbench takes the window’s height without being measured at its own first', async (t) => {
  const page = await workbench(t);
  const body = () =>
    page.evaluate(() => {
      const element = document.querySelector('.desktop-body');
      return [getComputedStyle(element).flexBasis, Math.round(element.getBoundingClientRect().height)];
    });
  assert.deepEqual(await body(), ['0%', 900]);
  await page.setViewport({ width: 700, height: 600 });
  assert.deepEqual(await body(), ['0%', 600]);
  await page.evaluate(() => document.documentElement.setAttribute('data-mixdog-mobile-tabs', ''));
  assert.deepEqual(await body(), ['0%', 600]);
});

test('a divider pointed at lays the workbench out once; the drop mark glides, and not where motion is reduced', async (t) => {
  const page = await workbench(t);
  const divider = await page.$eval('.pane-resize-handle', (handle) => handle.getBoundingClientRect().left);
  assert.ok((await layoutsOf(page, () => page.mouse.move(divider + 0.5, 300))) <= 1);

  await page.evaluate(() => {
    const mark = document.createElement('div');
    mark.className = 'pane-drop-overlay';
    mark.style.cssText = 'left:0;top:0;width:400px;height:800px';
    document.body.append(mark);
  });
  // Read where each 60 Hz frame of the glide would show it, in one task: how many the machine shows is its own affair.
  const glided = await page.$eval('.pane-drop-overlay', (mark) => {
    const left = () => mark.getBoundingClientRect().left;
    const lefts = [left()];
    mark.style.left = '400px';
    const glide = mark.getAnimations().find((animation) => animation.transitionProperty === 'left');
    const state = glide?.playState;
    if (glide) {
      const { endTime } = glide.effect.getComputedTiming();
      glide.pause();
      for (let time = 1000 / 60; time < endTime; time += 1000 / 60) {
        glide.currentTime = time;
        lefts.push(left());
      }
      glide.finish();
    }
    lefts.push(left());
    return { state, lefts };
  });
  assert.equal(glided.state, 'running', 'the mark glides to the next zone');
  assert.ok(glided.lefts.length >= 5, `at least three frames show it between the zones: ${glided.lefts}`);
  assert.ok(
    glided.lefts.every((left, at) => at === 0 || left > glided.lefts[at - 1]),
    `each frame shows it further on: ${glided.lefts}`
  );
  assert.deepEqual([glided.lefts[0], glided.lefts.at(-1)], [0, 400]);
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  const toFirstZone = () =>
    page.$eval('.pane-drop-overlay', (mark) => {
      mark.style.left = '0px';
    });
  assert.equal(await layoutsOf(page, toFirstZone), 1);
});
