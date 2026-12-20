import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import { freshPage } from './test-support/shared-chrome.mjs';

const sheets = [
  './desktop/04-workspace-tabs.css',
  './desktop/06-activity-rail.css',
  './desktop/08-mobile-tabs.css',
  './desktop/10-rail-pages.css',
  './desktop/19-studio.css',
  './desktop/25-scm-dock.css',
  './session-rail.css',
  './route-chain-editor.css',
  './settings/harness-system-panel.css',
  './desktop/drag-feedback.css',
];

// Whole rows, tabs and their buttons became drag handles and showed grab on a plain hover.
test('a row, tab or button that also drags keeps its own cursor; only a grip and a running drag grab', async (t) => {
  const page = await freshPage(t);
  await page.setContent(`
    <div class="session-sidebar-sessions">
      <div class="session-row" data-drag-handle draggable="true" id="session-row">
        <button class="session-row-main" id="session-main">Session</button>
      </div>
      <div class="session-row" data-drag-handle data-dragging="true">
        <button class="session-row-main" id="session-dragging">Dragging</button>
      </div>
      <div class="sidebar-category-header" data-drag-handle draggable="true">
        <button class="sidebar-heading-toggle" id="section-head">Section</button>
      </div>
    </div>
    <div class="session-sidebar-panels">
      <button class="schedules-row utilities-row" data-drag-handle draggable="true" id="utility-row">Row</button>
    </div>
    <div class="utility-dock">
      <button class="agent-chat-row-main" data-drag-handle draggable="true" id="agent-row">Agent</button>
    </div>
    <button class="session-rail-tg" data-drag-handle draggable="true" id="rail-head">Changes</button>
    <button class="dock-file-row" data-drag-handle draggable="true" id="explorer-row">file.ts</button>
    <div class="studio-tile" data-drag-handle draggable="true">
      <button class="studio-tile-open" id="studio-tile">Tile</button>
    </div>
    <div class="activity-rail"><button data-drag-handle draggable="true" id="rail-pin">Pin</button></div>
    <div class="workspace-tabs">
      <div class="workspace-tab" draggable="true" id="tab"><button class="workspace-tab-main" id="tab-main">Tab</button></div>
    </div>
    <div class="workbench-side-section-body">
      <div class="utility-dock"><div class="utility-dock-header" draggable="true" id="dock-header"><b>Files</b></div></div>
    </div>
    <span class="session-panel-title" draggable="true" id="panel-title">Sessions</span>
    <button class="route-chain-handle" data-drag-handle="grip touch" id="grip">grip</button>
    <button class="route-chain-handle" data-drag-handle="grip touch" data-dragging="true" id="grip-dragging">grip</button>
    <button class="harness-system-grip" data-drag-handle="grip touch" data-dragging="true" data-drag-invalid id="grip-refused">grip</button>
    <ul><li data-drag-handle data-dragging="true" id="row-dragging">Account</li></ul>
  `);
  for (const file of sheets) {
    await page.addStyleTag({ content: await readFile(new URL(file, import.meta.url), 'utf8') });
  }
  const cursorAfterHover = async (id) => {
    await page.hover(`#${id}`);
    return page.$eval(`#${id}`, (element) => getComputedStyle(element).cursor);
  };

  assert.equal(await cursorAfterHover('session-main'), 'pointer', 'a session row button keeps its pointer');
  for (const id of ['utility-row', 'agent-row', 'rail-head', 'explorer-row', 'studio-tile']) {
    assert.equal(await cursorAfterHover(id), 'pointer', `#${id} keeps its pointer`);
  }
  for (const id of ['session-row', 'section-head', 'rail-pin', 'tab', 'tab-main', 'dock-header', 'panel-title']) {
    assert.doesNotMatch(await cursorAfterHover(id), /grab/, `#${id} shows no grab cursor at rest`);
  }

  assert.equal(await cursorAfterHover('grip'), 'grab', 'a dedicated grip shows grab');
  await page.mouse.down();
  assert.equal(await page.$eval('#grip', (element) => getComputedStyle(element).cursor), 'grabbing');
  await page.mouse.up();

  const cursor = (id) => page.$eval(`#${id}`, (element) => getComputedStyle(element).cursor);
  assert.equal(await cursor('grip-dragging'), 'grabbing', 'a grip shows grabbing while its drag runs');
  assert.equal(await cursor('row-dragging'), 'grabbing', 'a row that is its own handle shows grabbing while it drags');
  assert.equal(await cursor('session-dragging'), 'grabbing', 'a dragged session row keeps grabbing over its button');
  assert.equal(await cursor('grip-refused'), 'not-allowed', 'a refused drop shows not-allowed over grabbing');
});
