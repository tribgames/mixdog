import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from 'esbuild';
import puppeteer from 'puppeteer-core';
import { sessionRailFit } from './session-rail-layout.ts';

// Where the undo preview stands in Chromium's real layout: centred on the conversation of the pane its message is
// in, not on the pane cell, whose box also holds the session panel and the side dock.
const resolveDir = fileURLToPath(new URL('.', import.meta.url));
const loader = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' };

const HARNESS = `
  import { flushSync } from 'react-dom';
  import { createRoot } from 'react-dom/client';
  import { MessageUndoDialog } from './MessageUndoDialog';
  import { SessionRailCard } from './SessionRailCard';

  const preview = {
    position: 'p1', previewToken: 'token', removedTurns: 1, removedMessages: 2, turns: [], files: [],
    discardedQueuedMessages: { count: 0, texts: [] }, stoppedWork: { agentTasks: [], shellJobs: [] },
    fixedLimitations: [],
    choices: [
      { mode: 'conversationOnly', available: true, reasons: [] },
      { mode: 'conversationAndFiles', available: true, reasons: [] },
    ],
  };

  // A split: another pane on the left, so the window's centre is not this pane's.
  function Panes({ width, rail, dock, open }) {
    return <div style={{ display: 'flex' }}><div style={{ width: 500, flex: 'none' }} />
      <div style={{ width, flex: 'none' }}><div className="pane-cell" style={{ height: 700 }}>
        <div className="workspace-tabs-shell" style={{ height: 44 }} />
        <div className="pane-surface-stack">
          <div className="pane-conversation-slot">
            <div className="conversation-persistent-surface">
              <div className="workspace">
                <div className="conversation">
                  <div className="transcript"><button type="button" className="probe-anchor">Undo</button></div>
                  <div className="composer-region"><div style={{ height: 60 }} /></div>
                </div>
              </div>
            </div>
          </div>
        </div>
        {dock && <div className="pane-side-dock" data-placement="right" data-open="true" data-overlay="false" data-expanded="false">
          <div className="pane-side-dock-main">
            <div className="workbench-side-panel" data-side="right" data-embedded="true"
              style={{ width: dock, '--workbench-side-panel-width': dock + 'px' }} />
          </div>
        </div>}
        {rail && <SessionRailCard leafId="leaf" sessionId="s" width={rail.width} reserve={rail.reserve} />}
        {open && <MessageUndoDialog anchor={document.querySelector('.probe-anchor')} preview={preview} changed={false}
          onCancel={() => {}} onConfirm={() => {}} />}
      </div></div>
    </div>;
  }
  let root;
  // The pane first, then the dialog its message's control raises.
  window.openOver = (width, rail, dock) => {
    root ??= createRoot(document.getElementById('root'));
    flushSync(() => root.render(<Panes width={width} rail={rail} dock={dock} open={false} />));
    flushSync(() => root.render(<Panes width={width} rail={rail} dock={dock} open />));
  };
  const box = (selector) => {
    const rect = document.querySelector(selector)?.getBoundingClientRect();
    return rect ? { left: rect.left, right: rect.right, top: rect.top, bottom: rect.bottom } : null;
  };
  window.measure = () => ({
    cell: box('.pane-cell'),
    cellWidth: document.querySelector('.pane-cell').clientWidth,
    surface: box('.pane-surface-stack'),
    panel: box('.session-rail'),
    dialog: box('.message-undo-dialog'),
  });
`;

async function openPage(t) {
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: HARNESS },
      outfile: 'pane-dialog-centre.js',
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
      outfile: 'pane-dialog-centre.css',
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

const near = (actual, expected, message) =>
  assert.ok(Math.abs(actual - expected) <= 1, `${message}: ${actual} ≠ ${expected}`);
const middle = (start, end) => (start + end) / 2;

test("the undo preview centres on its pane's conversation with the session panel beside it or closed, and with a side dock open", async (t) => {
  const { page, errors } = await openPage(t);
  const open = async (width, rail, dock) => {
    await page.evaluate((w, r, d) => window.openOver(w, r, d), width, rail, dock);
    return page.evaluate(() => window.measure());
  };
  const centredOn = (shown, left, right, label) => {
    near(middle(shown.dialog.left, shown.dialog.right), middle(left, right), `${label}: across`);
    near(
      middle(shown.dialog.top, shown.dialog.bottom),
      middle(shown.surface.top, shown.surface.bottom),
      `${label}: down`
    );
  };

  const closed = await open(1300, null, null);
  centredOn(closed, closed.surface.left, closed.surface.right, 'panel closed');

  const fit = sessionRailFit({ cellWidth: closed.cellWidth, railPref: 400 });
  const beside = await open(1300, fit, null);
  assert.ok(beside.panel, 'the panel beside');
  centredOn(beside, beside.surface.left, beside.panel.left, 'panel beside: the room left of it');
  assert.ok(
    middle(beside.dialog.left, beside.dialog.right) < middle(beside.cell.left, beside.cell.right) - 100,
    'panel beside: not the cell centre'
  );

  const docked = await open(1300, null, 420);
  assert.ok(docked.surface.right < docked.cell.right - 400, 'the dock takes its column');
  centredOn(docked, docked.surface.left, docked.surface.right, 'dock open');
  assert.deepEqual(errors, []);
});

test('in a narrow pane the undo preview stays inside the pane, still centred on its conversation', async (t) => {
  const { page, errors } = await openPage(t);
  for (const width of [420, 340]) {
    await page.evaluate((w) => window.openOver(w, null, null), width);
    const shown = await page.evaluate(() => window.measure());
    assert.ok(shown.dialog.left >= shown.cell.left && shown.dialog.right <= shown.cell.right, `${width}: inside`);
    assert.ok(shown.dialog.top >= shown.cell.top && shown.dialog.bottom <= shown.cell.bottom, `${width}: inside`);
    near(
      middle(shown.dialog.left, shown.dialog.right),
      middle(shown.surface.left, shown.surface.right),
      `${width}: centred`
    );
  }
  assert.deepEqual(errors, []);
});
