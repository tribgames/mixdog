import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

const PANE = '<div class="pane-split-cell" style="flex:0.5 1 0%"><div class="pane-leaf"></div></div>';
const section = (view) =>
  `<section class="workbench-side-section" data-sectioned="true" style="--workbench-side-section-basis:50%">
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
        ${section('<div class="sidebar session-sidebar"><div class="session-sidebar-scroll"><p id="row">row</p></div></div>')}
        ${section('<p id="other">row</p>')}
      </div></div></aside></div>
    <main class="main-panel"><div class="pane-split pane-split-row">${PANE}<div class="pane-resize-handle"></div>${PANE}</div></main>
    </div></div></body></html>`);
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  return page;
}

/** The layouts of the page while `act` and what it started run. */
async function layoutsOf(page, act) {
  await page.evaluate(() => new Promise((resolve) => setTimeout(resolve, 300)));
  const before = (await page.metrics()).LayoutCount;
  await act();
  await page.evaluate(() => new Promise((resolve) => setTimeout(resolve, 300)));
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
        floor: getComputedStyle(document.querySelector('.session-sidebar-scroll')).minWidth,
        held: ['#row', '#other'].map((id) =>
          getComputedStyle(document.querySelector(id)).getPropertyValue('--workbench-side-panel-width')
        ),
      };
    }, width);
  for (const width of [320, 360])
    assert.deepEqual(await read(`${width}px`), { panel: width, floor: `${width - 16}px`, held: ['', ''] });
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
  const toNextZone = (left) => () =>
    page.$eval(
      '.pane-drop-overlay',
      (mark, to) => {
        mark.style.left = `${to}px`;
      },
      left
    );
  assert.ok((await layoutsOf(page, toNextZone(400))) > 1);
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  assert.equal(await layoutsOf(page, toNextZone(0)), 1);
});
