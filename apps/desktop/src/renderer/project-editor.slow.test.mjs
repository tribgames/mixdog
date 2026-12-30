import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build, noPaneChunks } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';

test('project memory opens from one catalog, survives tabs and refreshes all scopes after writes', async (t) => {
  const bundle = await build({
    stdin: {
      resolveDir: fileURLToPath(new URL('.', import.meta.url)),
      loader: 'tsx',
      // TUI-shared modules read \`process\` and \`import.meta.url\` at module
      // scope. As in the renderer entries (main.tsx, bootstrap.tsx) the
      // process shim loads first, and the URL is a chunk's, as Vite's ESM
      // output gives it.
      contents: `
        import './process-shim';
        import React, { useRef, useState } from 'react';
        import { createRoot } from 'react-dom/client';
        import { flushSync } from 'react-dom';
        import { ProjectsPane } from './ProjectsView';
        import { WorkflowsPane } from './WorkflowsView';
        import { activityRailPinsOf } from '../shared/activity-rail-layout';
        import { ActivityRailNavigation } from './activity-rail-navigation';
        import { railItems } from './activity-rail-places';
        import { useActivityRailLayout } from './use-activity-rail-layout';
        import { Folder, Layers3 } from 'lucide-react';
        const requests = [];
        const reads = [];
        const writes = [];
        window.fixture = { requests, reads, writes };
        let rail = { pins: ['sessions', 'agents', 'schedules'], revision: 1 };
        const railListeners = new Set();
        const saveRail = change => {
          rail = { ...rail, ...change, revision: rail.revision + 1 };
          for (const listener of railListeners) listener(rail);
          return rail;
        };
        window.mixdogDesktop = {
          rendererDiagnostic() {}, setTitleBarDimmed() {},
          readActivityRailPins: async () => rail,
          updateActivityRailPins: async pins => saveRail({ pins }),
          activityRailMovesAll: async () => true,
          updateActivityRailLayout: async layout =>
            ({ saved: true, state: saveRail({ layout, pins: activityRailPinsOf(layout) }) }),
          subscribeActivityRailPins: listener => {
            railListeners.add(listener);
            return () => railListeners.delete(listener);
          },
          invokeCapability: async ({ capability, args } = {}) =>
            capability === 'getProjectUndoSnapshots'
              ? {
                  value: {
                    projectPath: args?.[0] ?? '',
                    repositoryRoot: null,
                    bytes: 0,
                    exists: false,
                    busy: false,
                    canClear: false,
                  },
                }
              : { value: [] },
        };
        const root = createRoot(document.getElementById('root'));
        window.localStorage.setItem('mixdog.desktop.activity-rail-pins.v1', JSON.stringify(['sessions', 'agents', 'schedules']));
        function Rail({ section, onSelect }) {
          const ref = useRef(null);
          const layout = useActivityRailLayout();
          const destinations = [
            { id: 'projects', label: 'Projects', Icon: Folder },
            { id: 'workflows', label: 'Workflow', Icon: Layers3 },
          ].map(({ id, label, Icon }) => ({
            id, label, view: id, icon: size => <Icon size={size} />,
            active: id === section, button: { 'data-side-view': id }, onSelect: () => onSelect(id),
          }));
          return <aside ref={ref}><ActivityRailNavigation
            rail={ref} room={900} destinations={destinations} layout={layout} usageHeight={44} news={null} update={null}
            items={railItems(layout.layout, new Set(destinations.map(({ id }) => id)))}
          /></aside>;
        }
        function Fixture() {
          const [section, setSection] = useState('projects');
          return <>
          <style>{'.activity-rail-navigation { display:flex; flex-direction:column; width:48px } .activity-rail-navigation > button { width:48px; height:44px; flex-shrink:0 }'}</style>
          <Rail section={section} onSelect={setSection} />
          <div hidden={section !== 'projects'}><ProjectsPane
            active={section === 'projects'}
            projects={[{ path: 'a', name: 'Alpha' }, { path: 'b', name: 'Beta' }, { path: 'empty', name: 'Empty' }]}
            selectedProjectPath="a"
            onChooseFolder={async () => null} onCreateProject={async () => {}}
            onRename={() => {}} onRemove={() => {}}
            onMemoryControl={input => {
              if (input.op === 'list') {
                reads.push(input);
                return new Promise((resolve, reject) => { requests.push({ resolve, reject }); });
              }
              writes.push(input);
              if (input.op === 'edit' && input.target_project_id === 'alpha-scope') {
                return Promise.resolve('core edit failed: Destination memory scope changed. Refresh the instructions and try again.');
              }
              return Promise.resolve('core saved');
            }}
          /></div>
          <div hidden={section !== 'workflows'}><WorkflowsPane active={section === 'workflows'} /></div>
          </>;
        }
        flushSync(() => root.render(<Fixture />));
      `,
    },
    bundle: true,
    jsx: 'automatic',
    write: false,
    format: 'iife',
    loader: { '.css': 'empty' },
    define: {
      'process.env.NODE_ENV': '"production"',
      'import.meta.url': '"http://mixdog.test/assets/index.js"',
    },
    // The project list reaches the panes' chunks.
    plugins: [noPaneChunks],
  });
  const browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  const pageErrors = [];
  page.on('pageerror', (error) => pageErrors.push(String(error)));
  await page.setRequestInterception(true);
  page.on('request', (request) =>
    request.respond({
      status: 200,
      contentType: 'text/html',
      body: '<html><body><div id="root"></div></body></html>',
    })
  );
  await page.goto('http://mixdog.test');
  await page.addScriptTag({ content: bundle.outputFiles[0].text });
  await page.click('[data-activity-more]');
  await page.waitForFunction(() => document.activeElement?.dataset.actionId === 'projects');
  await page.keyboard.press('ArrowDown');
  assert.equal(await page.evaluate(() => document.activeElement.dataset.pinId), 'projects');
  await page.keyboard.press('Enter');
  assert.equal(
    await page.$eval('[data-activity-more]', (button) => button.previousElementSibling.dataset.sideView),
    'projects'
  );
  assert.equal(await page.$eval('[data-pin-id="projects"]', (button) => button.getAttribute('aria-checked')), 'true');
  await page.keyboard.press('Escape');
  await page.waitForSelector('[role="menu"]', { hidden: true });
  assert.equal(await page.$eval('[data-activity-more]', (button) => button === document.activeElement), true);
  await page.click('[data-activity-more]');
  await page.click('[data-pin-id="workflows"]');
  await page.click('[data-activity-more]');
  await page.evaluate(() => {
    window.fixture.dragEvents = [];
    for (const type of ['dragstart', 'dragover', 'drop', 'dragend']) {
      document.addEventListener(type, (event) => {
        window.fixture.dragEvents.push({
          type,
          id: event.target.closest('[data-side-view]')?.dataset.sideView,
          clientY: event.clientY,
          types: [...event.dataTransfer.types],
          accepted: event.defaultPrevented,
        });
      });
    }
  });
  // The button just added pushes the other down.
  await page.waitForFunction(() => {
    const [added, pushed] = ['workflows', 'projects'].map((id) =>
      document.querySelector(`.activity-rail-navigation > [data-side-view="${id}"]`)?.getBoundingClientRect()
    );
    return added && pushed && pushed.top >= added.bottom - 0.5;
  });
  const source = await page.$eval('[data-side-view="projects"]', (button) => {
    const rect = button.getBoundingClientRect();
    return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2 };
  });
  const target = await page.$eval('[data-side-view="workflows"]', (button) => {
    const rect = button.getBoundingClientRect();
    return { x: rect.left + rect.width / 2, y: rect.top + 4 };
  });
  await page.setDragInterception(true);
  await page.mouse.dragAndDrop(source, target);
  await page.setDragInterception(false);
  await page
    .waitForFunction(
      () => document.querySelector('.activity-rail-navigation > button')?.dataset.sideView === 'projects'
    )
    .catch(async (error) => {
      const state = await page.evaluate(() => ({
        order: [...document.querySelectorAll('.activity-rail-navigation > [data-side-view]')].map(
          (button) => button.dataset.sideView
        ),
        events: window.fixture.dragEvents.slice(-20),
      }));
      throw new Error(`${error.message}; drag state: ${JSON.stringify(state)}`, { cause: error });
    });
  // The card glides to its place, with a copy of the button in it.
  await page.waitForFunction(() => !document.querySelector('.drag-lift'));
  assert.deepEqual(
    await page.$$eval('.activity-rail-navigation > [data-side-view]', (buttons) =>
      buttons.map((button) => button.dataset.sideView)
    ),
    ['projects', 'workflows']
  );
  assert.deepEqual(await page.evaluate(async () => (await window.mixdogDesktop.readActivityRailPins()).pins), [
    'sessions',
    'agents',
    'schedules',
    'projects',
    'workflows',
  ]);
  assert.equal(
    await page.$eval('[data-activity-more]', (button) => button === button.parentElement.lastElementChild),
    true
  );
  assert.equal(await page.$eval('.projects-pane', (panel) => panel.getAttribute('data-surface-active')), 'true');
  // The editor is a lazy chunk (first-screen-deferred): nothing is read before a row first loads it, and from then
  // on every row shares that one read.
  assert.equal(await page.evaluate(() => window.fixture.reads.length), 0, JSON.stringify(pageErrors));
  const open = async (name) => {
    await page.evaluate((name) => {
      [...document.querySelectorAll('.projects-row')].find((row) => row.textContent.includes(name)).click();
    }, name);
    await page.waitForSelector('.mx-dialog-card');
  };
  const close = async () => {
    await page.waitForSelector('.mx-dialog-foot .is-quiet:not(:disabled)');
    await page.click('.mx-dialog-foot .is-quiet');
    await page.waitForSelector('.mx-dialog-card', { hidden: true });
  };
  const TEXT = '.mx-dialog-card div[aria-busy] textarea';
  const SAVE = '.projects-memory-actions button:not(.is-quiet-danger)';
  const DELETE = '.projects-memory-actions .is-quiet-danger';
  /** The first row's scope. */
  const pickScope = async (name) => {
    await page.click('[aria-label="Memory scope"]');
    await page.waitForSelector('[role="option"]');
    await page.evaluate((name) => {
      [...document.querySelectorAll('[role="option"]')].find((option) => option.textContent === name).click();
    }, name);
  };
  const settle = async (index, entries) => {
    await page.evaluate(
      ({ index, entries }) => {
        window.fixture.requests[index].resolve(
          JSON.stringify({
            entries,
            nextOffset: null,
            projectScopes: [
              { path: 'a', projectId: 'alpha-scope' },
              { path: 'b', projectId: 'beta-scope' },
              { path: 'empty', projectId: 'empty-scope' },
            ],
          })
        );
      },
      { index, entries }
    );
  };
  const alpha = { id: 1, summary: 'Alpha memory', project_id: 'alpha-scope', index_revision: 'alpha-v1' };
  const beta = { id: 1, summary: 'Beta memory', project_id: 'beta-scope', index_revision: 'beta-v1' };
  await open('Alpha');
  assert.equal(await page.$eval('.mx-dialog-card', (el) => /Loading|로딩/.test(el.textContent)), true);
  assert.equal(await page.$('[aria-label="Instructions markdown"]'), null);
  await close();
  await open('Beta');
  await close();
  await open('Alpha');
  assert.equal(await page.evaluate(() => window.fixture.reads.length), 1);
  assert.deepEqual(
    await page.evaluate(() => ({
      scope: window.fixture.reads[0].project_id,
      paths: window.fixture.reads[0].project_paths,
    })),
    { scope: '*', paths: ['a', 'b', 'empty'] }
  );
  await settle(0, [alpha, beta]);
  await page.waitForFunction((text) => document.querySelector(text)?.value === 'Alpha memory', {}, TEXT);
  // Saving an unchanged cached form must not overwrite newer disk content.
  await page.click('.mx-dialog-card button[type="submit"]');
  await page.waitForSelector('.mx-dialog-card', { hidden: true });
  assert.equal(await page.evaluate(() => window.fixture.writes.length), 0);
  await open('Beta');
  assert.equal(await page.$eval(TEXT, (el) => el.value), 'Beta memory');
  await close();
  await open('Empty');
  assert.equal(await page.$eval('.mx-dialog-card div[aria-busy]', (el) => el.getAttribute('aria-busy')), 'false');
  assert.equal(await page.$(TEXT), null);
  await close();
  await open('Alpha');
  assert.equal(await page.evaluate(() => window.fixture.reads.length), 1);
  // Switching destinations closes the portal but retains the warmed catalog.
  // The open editor keeps presses off the page behind it, so the page is told, as by a shortcut.
  await page.$eval('[data-activity-more]', (button) => button.click());
  await page.waitForSelector('[data-action-id="workflows"]');
  await page.$eval('[data-action-id="workflows"]', (button) => button.click());
  await page.waitForSelector('.mx-dialog-card', { hidden: true });
  await page.waitForSelector('.projects-pane[data-surface-active="false"]');
  await page.click('[data-side-view="projects"]');
  await page.waitForFunction(() => window.fixture.reads.length === 2);
  await open('Alpha');
  assert.equal(
    await page.$eval(TEXT, (el) => el.value),
    'Alpha memory',
    'a pending background refresh must not hide cached text'
  );
  await page.$eval(TEXT, (el) => {
    el.focus();
    el.setSelectionRange(el.value.length, el.value.length);
  });
  await page.type(TEXT, ' edited');
  assert.deepEqual(pageErrors, [], 'typing into a cached memory must not unmount the editor');
  await pickScope('Common');
  await page.click(SAVE);
  await page.waitForFunction(() => window.fixture.writes.length === 1);
  assert.deepEqual(
    await page.evaluate(() => ({
      op: window.fixture.writes[0].op,
      from: window.fixture.writes[0].project_id,
      to: window.fixture.writes[0].target_project_id,
      folder: window.fixture.writes[0].destination_cwd ?? null,
      verbatim: window.fixture.writes[0].verbatim,
      revision: window.fixture.writes[0].index_revision,
      summary: window.fixture.writes[0].summary,
    })),
    {
      op: 'edit',
      from: 'alpha-scope',
      to: 'common',
      folder: null,
      verbatim: true,
      revision: 'alpha-v1',
      summary: 'Alpha memory edited',
    }
  );
  await page.waitForFunction(() => window.fixture.reads.length === 3);
  const moved = { id: 1, summary: 'Alpha memory edited', project_id: null, index_revision: 'common-v2' };
  await settle(2, [moved, beta]);
  await page.waitForSelector(TEXT, { hidden: true });
  await close();
  // A pre-save refresh finishing later cannot undo the move in the cache.
  await settle(1, [alpha, beta]);
  await open('Common Memory');
  assert.equal(await page.$eval(TEXT, (el) => el.value), 'Alpha memory edited');
  assert.equal(await page.evaluate(() => window.fixture.reads.length), 3);
  await page.click(DELETE);
  assert.equal(await page.evaluate(() => window.fixture.writes.length), 1);
  await page.click('.projects-memory-actions .is-danger');
  await page.waitForFunction(() => window.fixture.writes.length === 2);
  assert.deepEqual(
    await page.evaluate(() => ({
      op: window.fixture.writes[1].op,
      scope: window.fixture.writes[1].project_id,
      revision: window.fixture.writes[1].index_revision,
    })),
    { op: 'delete', scope: 'common', revision: 'common-v2' }
  );
  await page.waitForFunction(() => window.fixture.reads.length === 4);
  await settle(3, [beta]);
  await page.waitForSelector(TEXT, { hidden: true });
  await page.click('[aria-label="Add memory"]');
  await page.type(TEXT, 'New Beta rule');
  await pickScope('Beta');
  await page.click('.projects-memory-actions button:last-child');
  await page.waitForFunction(() => window.fixture.reads.length === 5);
  assert.deepEqual(await page.evaluate(() => window.fixture.writes[2]), {
    action: 'core',
    op: 'add',
    summary: 'New Beta rule',
    verbatim: true,
    project_id: 'beta-scope',
    destination_cwd: 'b',
  });
  await settle(4, [
    { ...beta, index_revision: 'beta-v2' },
    { id: 2, summary: 'New Beta rule', project_id: 'beta-scope', index_revision: 'beta-v2' },
  ]);
  await page.waitForSelector(TEXT, { hidden: true });
  await close();
  await open('Beta');
  assert.deepEqual(await page.$$eval(TEXT, (els) => els.map((el) => el.value)), ['Beta memory', 'New Beta rule']);
  await pickScope('Alpha');
  await page.click(SAVE);
  await page.waitForSelector('.mx-dialog-card .error-notice [aria-expanded]');
  await page.click('.mx-dialog-card .error-notice [aria-expanded]');
  await page.waitForFunction(() =>
    document
      .querySelector('.mx-dialog-card .error-notice-details')
      ?.textContent.includes('Destination memory scope changed')
  );
  assert.deepEqual(
    await page.evaluate(() => {
      const { target_project_id, destination_cwd, index_revision } = window.fixture.writes[3];
      return { target_project_id, destination_cwd, index_revision };
    }),
    { target_project_id: 'alpha-scope', destination_cwd: 'a', index_revision: 'beta-v2' }
  );
  assert.deepEqual(await page.$$eval(TEXT, (els) => els.map((el) => el.value)), ['Beta memory', 'New Beta rule']);
  assert.equal(await page.evaluate(() => window.fixture.reads.length), 5);
  assert.deepEqual(pageErrors, []);
});
