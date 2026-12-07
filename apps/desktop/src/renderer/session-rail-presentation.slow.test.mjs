import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from 'esbuild';
import puppeteer from 'puppeteer-core';
import { DESKTOP_WORKSPACE_MIN_WIDTH } from '../shared/window-layout.ts';
import { SESSION_RAIL_GAP, SESSION_RAIL_MIN_WIDTH, sessionRailFit } from './session-rail-layout.ts';
import { PANE_SIDE_DOCK_SHEET_FRAME_WIDTH } from './pane-side-dock-model.ts';

const resolveDir = fileURLToPath(new URL('.', import.meta.url));
const loader = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' };
const PREF = 400;
// The narrowest pane that holds the conversation at its floor beside the panel at its minimum.
const BESIDE_MIN = DESKTOP_WORKSPACE_MIN_WIDTH + SESSION_RAIL_GAP + SESSION_RAIL_MIN_WIDTH;

/** The dock as it lays out in a pane cell, with the panel decided beside it. */
async function dockAndRail(cellWidth, { open = true, bottom = false } = {}) {
  const { paneDockRailLayout } = await import('./pane-side-dock.tsx');
  return paneDockRailLayout({
    cellWidth,
    bottom,
    sheetFrame: PANE_SIDE_DOCK_SHEET_FRAME_WIDTH,
    rail: PREF,
    dock: {
      openNow: open,
      mobileSheet: false,
      diffShowing: false,
      sessionSurfaceShowing: true,
      sessionMin: 280,
      sessionPref: 500,
      panelPref: 500,
      diffPref: 500,
    },
  });
}

test('the panel stands beside the conversation while the conversation keeps its floor, and gives way below that pane width', async () => {
  const fit = (cellWidth) => sessionRailFit({ cellWidth, railPref: PREF });
  assert.deepEqual(fit(DESKTOP_WORKSPACE_MIN_WIDTH + SESSION_RAIL_GAP + PREF), {
    width: PREF,
    reserve: PREF + SESSION_RAIL_GAP,
  });
  assert.deepEqual(fit(BESIDE_MIN), {
    width: SESSION_RAIL_MIN_WIDTH,
    reserve: SESSION_RAIL_MIN_WIDTH + SESSION_RAIL_GAP,
  });
  assert.deepEqual(fit(BESIDE_MIN - 1), { width: 0, reserve: 0 });

  // While no dock is open at its side the panel is decided by the pane's width alone, a dock below the conversation
  // changing nothing; a dock open at the side, inline or floating, covers it.
  const seen = { inline: 0, overlay: 0 };
  for (let cellWidth = 10; cellWidth <= 3000; cellWidth += 7) {
    assert.deepEqual((await dockAndRail(cellWidth, { open: false })).rail, fit(cellWidth), `${cellWidth}: folded dock`);
    assert.equal(fit(cellWidth).width > 0, cellWidth >= BESIDE_MIN, `${cellWidth}: shown only with room`);
    const below = await dockAndRail(cellWidth, { bottom: true });
    assert.deepEqual(below.rail, fit(cellWidth), `${cellWidth}: a dock below`);
    const side = await dockAndRail(cellWidth);
    assert.equal(side.rail.width, 0, `${cellWidth}: a dock at the side covers the panel`);
    assert.equal(side.rail.reserve, 0, `${cellWidth}: the conversation gives up room for the dock alone`);
    seen[side.dock.overlay ? 'overlay' : 'inline'] += 1;
  }
  assert.ok(seen.inline > 0 && seen.overlay > 0, 'both dock layouts are covered');
});

// A pane cell (the app's own elements and styles): its tab strip with the panel's toggle at its end, its
// conversation, the side dock (inline or floating) and the session panel.
const HARNESS = `
  import { flushSync } from 'react-dom';
  import { createRoot } from 'react-dom/client';
  import { SessionRailCard } from './SessionRailCard';

  function Pane({ width, rail, dock }) {
    return <div style={{ width }}><div className="pane-cell" style={{ height: 700 }}>
      <div className="workspace-tabs-shell" style={{ height: 44 }}>
        <nav className="workspace-tabs"><div className="workspace-tab active" style={{ width: 160 }} /></nav>
        <button type="button" className="workspace-tab-new"><span className="workspace-tab-new-mark" /></button>
        <div className="workspace-tabs-trailing">
          <div className="pane-dock-toggles" style={{ minWidth: 28, minHeight: 28 }}>
            <button type="button" className="pane-dock-toggle" data-view="visualize" />
            <button type="button" className="pane-dock-toggle" data-view="terminal" />
            <button type="button" className="pane-dock-toggle" data-view="session-panel" />
          </div>
        </div>
      </div>
      <div className="pane-surface-stack">
        <div className="pane-surface-handoff-layer">
          <div className="pane-conversation-slot">
            <div className="conversation-persistent-surface">
              <div className="workspace">
                <div className="conversation">
                  <div className="transcript-shell">
                    <div className="transcript">
                      <div className="probe-row" style={{ maxWidth: 'var(--pane-scroll-column)', marginInline: 'auto', height: 3000 }} />
                    </div>
                  </div>
                  <div className="composer-region"><div className="probe-composer" style={{ height: 60 }}>
                    <textarea className="probe-input" /><button type="button" className="probe-send">Send</button>
                  </div></div>
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>
      {dock && <div className="pane-side-dock" data-placement="right" data-open="true" data-overlay={dock.overlay ? 'true' : 'false'} data-expanded="false">
        <div className="pane-side-dock-main">
          <div className="workbench-side-panel" data-side="right" data-embedded="true"
            style={{ width: dock.width, '--workbench-side-panel-width': dock.width + 'px' }}>
            <div className="workbench-side-panel-resize" />
          </div>
        </div>
      </div>}
      {rail && <SessionRailCard leafId="leaf" sessionId="s" width={rail.width} reserve={rail.reserve} covered={rail.width === 0} />}
    </div></div>;
  }
  let root;
  // The cell narrows inside a wide window, as a split pane does: its own container queries, not the window's.
  window.mountFixture = (width, rail, dock) => {
    root ??= createRoot(document.getElementById('root'));
    flushSync(() => root.render(<Pane width={width} rail={rail} dock={dock} />));
  };
  const box = (selector) => {
    const rect = document.querySelector(selector)?.getBoundingClientRect();
    return rect ? { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom } : null;
  };
  const owner = (x, y) => {
    const hit = document.elementFromPoint(x, y);
    if (hit?.closest('.pane-side-dock')) return 'dock';
    if (hit?.closest('.session-rail')) return 'rail';
    if (hit?.closest('.pane-dock-toggle')) return 'toggle';
    if (hit?.closest('.workspace-tab-new')) return 'new';
    return String(hit?.className || hit?.tagName);
  };
  // Who takes the middle of the strip's new task slot and of each of its end buttons.
  window.stripControls = () =>
    ['.workspace-tab-new', ...[...document.querySelectorAll('.pane-dock-toggle')].map((button) => '[data-view="' + button.dataset.view + '"]')]
      .map((selector) => {
        const rect = box(selector);
        return { selector, hit: owner((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2) };
      });
  window.measure = () => {
    const toggle = box('.pane-dock-toggle[data-view="session-panel"]');
    const panel = box('.session-rail');
    return {
      cell: box('.pane-cell'),
      cellWidth: document.querySelector('.pane-cell').clientWidth,
      strip: box('.workspace-tabs-shell'),
      stripMargin: getComputedStyle(document.querySelector('.workspace-tabs-shell')).marginRight,
      surface: box('.pane-surface-stack'),
      scroller: box('.transcript'),
      row: box('.probe-row'),
      composer: box('.composer-region'),
      panel,
      panelShown: Boolean(document.querySelector('.session-rail:not([hidden])')),
      resize: box('.session-rail-resize'),
      dock: box('.pane-side-dock'),
      dockEdge: box('.pane-side-dock .workbench-side-panel-resize'),
      railVars: ['--session-rail-reserve', '--session-rail-band']
        .map((name) => document.querySelector('.pane-cell').style.getPropertyValue(name))
        .join(''),
      // Whether the composer under the panel can take focus (Tab or a click) and so typing.
      composerReachable: (() => {
        const input = document.querySelector('.probe-input');
        input.focus();
        const reached = document.activeElement === input;
        input.blur();
        return reached;
      })(),
      toggleHit: toggle && owner((toggle.left + toggle.right) / 2, (toggle.top + toggle.bottom) / 2),
      // Who takes each whole pixel across the panel, at its middle row.
      across: panel
        ? Array.from({ length: Math.floor(panel.right - Math.ceil(panel.left)) }, (_, index) => {
            const x = Math.ceil(panel.left) + index;
            return { x, hit: owner(x, (panel.top + panel.bottom) / 2) };
          })
        : [],
    };
  };
`;

async function openPage(t) {
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: HARNESS },
      outfile: 'session-rail-presentation.js',
      bundle: true,
      write: false,
      format: 'iife',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://localhost/renderer/"' },
      loader,
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents:
          '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css"; @import "./pane-layout.css";',
      },
      outfile: 'session-rail-presentation.css',
      bundle: true,
      write: false,
      loader,
    }),
  ]);
  const browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  t.after(() => browser.close());
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.stack.split('\n').slice(0, 4).join(' <- ')));
  await page.setViewport({ width: 2000, height: 800 });
  await page.setContent('<!doctype html><html><body style="margin:0"><div id="root"></div></body></html>');
  const css = bundle.outputFiles.find((file) => file.path.endsWith('.css'));
  if (css) await page.addStyleTag({ content: css.text });
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  await page.addScriptTag({ content: 'window.process = { env: {}, platform: "win32", argv: [], versions: {} };' });
  await page.addScriptTag({ content: bundle.outputFiles.find((file) => file.path.endsWith('.js')).text });
  assert.deepEqual(errors, [], 'the fixture loads');
  return { page, errors };
}

test('beside the conversation, or gone in a pane too narrow for it: where the panel stands, what it leaves the conversation, and the toggle', async (t) => {
  const { page, errors } = await openPage(t);
  const near = (actual, expected, message) =>
    assert.ok(Math.abs(actual - expected) <= 1, `${message}: ${actual} ≠ ${expected}`);
  // The pane at `cellWidth`, bare and then with the panel as sessionRailFit places it there.
  const at = async (cellWidth) => {
    const mount = (rail) => page.evaluate((w, r) => window.mountFixture(w, r, null), cellWidth, rail);
    await mount(null);
    const bare = await page.evaluate(() => window.measure());
    const fit = sessionRailFit({ cellWidth: bare.cellWidth, railPref: PREF });
    await mount(fit);
    return { bare, fit, shown: await page.evaluate(() => window.measure()) };
  };

  // Beside: a band from the pane's top, the strip ending at it, the conversation re-centred left of it.
  const beside = await at(BESIDE_MIN + 40);
  assert.equal(beside.shown.panelShown, true);
  near(beside.shown.panel.right, beside.shown.cell.right, "beside: on the pane's edge");
  near(beside.shown.panel.top, beside.shown.cell.top, "beside: from the pane's top");
  near(beside.shown.strip.right, beside.shown.panel.left, 'beside: the strip ends at the panel');
  assert.ok(beside.shown.composer.right <= beside.shown.panel.left + 1, 'beside: the composer left of the panel');
  assert.equal(beside.shown.toggleHit, 'toggle', 'beside: the toggle is reachable');
  assert.ok(beside.shown.resize, 'beside: its resize edge');

  // Narrower (the panes of a 900px window with the session list open, and of the least window): the panel gives
  // way, and the conversation, its strip and its composer keep the whole pane.
  for (const cellWidth of [BESIDE_MIN - 1, 596, 352]) {
    const narrow = await at(cellWidth);
    assert.equal(narrow.fit.width, 0, `${cellWidth}: no room beside the conversation`);
    assert.equal(narrow.shown.panelShown, false, `${cellWidth}: nothing of the panel drawn`);
    assert.equal(narrow.shown.railVars, '', `${cellWidth}: the conversation gives up nothing for it`);
    assert.equal(narrow.shown.stripMargin, '0px', `${cellWidth}: the strip keeps its width`);
    for (const part of ['row', 'composer', 'scroller']) {
      near(narrow.shown[part].left, narrow.bare[part].left, `${cellWidth}: the ${part} keeps its place`);
      near(narrow.shown[part].right, narrow.bare[part].right, `${cellWidth}: the ${part} keeps its width`);
    }
    assert.equal(narrow.shown.toggleHit, 'toggle', `${cellWidth}: the toggle is reachable`);
    assert.equal(narrow.shown.composerReachable, true, `${cellWidth}: the composer takes typing`);
  }
  assert.deepEqual(errors, []);
});

test("a dock open at the pane's side covers the session panel: nothing of it beside or behind the dock, the conversation giving up room for the dock alone; closed, the panel is back", async (t) => {
  const { page, errors } = await openPage(t);
  // The pane drawn as the layout places it: the panel only while it has a width.
  const draw = async (cellWidth, open) => {
    await page.evaluate((w) => window.mountFixture(w, null, null), cellWidth);
    const measured = await page.evaluate(() => document.querySelector('.pane-cell').clientWidth);
    const { dock, rail } = await dockAndRail(measured, { open });
    const sheet = open ? { overlay: dock.overlay, width: dock.baseAsideWidth } : null;
    await page.evaluate((w, r, d) => window.mountFixture(w, r, d), cellWidth, rail.width > 0 ? rail : null, sheet);
    return { dock, rail, measured, shown: await page.evaluate(() => window.measure()) };
  };
  // 1,400px: the dock inline (the reported case); 600px and 330px: floating over the conversation, in panes too narrow
  // for the panel.
  for (const [cellWidth, overlay] of [
    [1400, false],
    [600, true],
    [330, true],
  ]) {
    const docked = await draw(cellWidth, true);
    assert.equal(docked.dock.overlay, overlay, `${cellWidth}: the dock's layout`);
    assert.equal(docked.rail.width, 0, `${cellWidth}: no panel`);
    assert.equal(docked.shown.panel, null, `${cellWidth}: nothing of the panel drawn`);
    assert.equal(docked.shown.railVars, '', `${cellWidth}: the conversation gives up nothing for it`);
    assert.equal(docked.shown.stripMargin, '0px', `${cellWidth}: the strip gives up nothing for it`);
    assert.equal(docked.shown.composerReachable, true, `${cellWidth}: the composer stays usable`);
    // Left of the dock's edge, beside it: the conversation, not the panel.
    const y = (docked.shown.surface.top + docked.shown.surface.bottom) / 2;
    const left = Math.min(docked.shown.dock.left, docked.shown.dockEdge.left);
    const beside = await page.evaluate(
      (x, at) =>
        document.elementFromPoint(x, at)?.closest('.pane-side-dock, .session-rail, .pane-conversation-slot')?.className,
      Math.floor(left) - 2,
      y
    );
    if (left > 2) assert.equal(beside, 'pane-conversation-slot', `${cellWidth}: the conversation beside the dock`);
    if (!overlay) {
      assert.ok(
        docked.shown.scroller.right <= docked.shown.dock.left + 1,
        `${cellWidth}: the conversation left of the dock`
      );
    }
    // Closed: the panel is back where the pane's width puts it.
    const closed = await draw(cellWidth, false);
    const fit = sessionRailFit({ cellWidth: closed.measured, railPref: PREF });
    assert.deepEqual(closed.rail, fit, `${cellWidth}: back`);
    assert.equal(closed.shown.panelShown, fit.width > 0, `${cellWidth}: shown where the pane has room`);
  }
  assert.deepEqual(errors, []);
});

test("at every pane width the tab strip's new task slot and end buttons, the panel's toggle among them, stay clear of the panel", async (t) => {
  const { page, errors } = await openPage(t);
  await page.evaluate(() => window.mountFixture(1000, null, null));
  const frame = 1000 - (await page.evaluate(() => document.querySelector('.pane-cell').clientWidth));
  for (const pref of [SESSION_RAIL_MIN_WIDTH, 560]) {
    for (let width = 320; width <= 760; width += 1) {
      const fit = sessionRailFit({ cellWidth: width - frame, railPref: pref });
      await page.evaluate((w, r) => window.mountFixture(w, r, null), width, fit);
      const covered = (await page.evaluate(() => window.stripControls())).filter(
        ({ selector, hit }) => hit !== (selector === '.workspace-tab-new' ? 'new' : 'toggle')
      );
      assert.deepEqual(covered, [], `${pref}px panel, ${fit.width}px shown, in a ${width - frame}px pane`);
    }
  }
  assert.deepEqual(errors, []);
});
