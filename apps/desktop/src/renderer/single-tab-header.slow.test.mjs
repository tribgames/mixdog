// Real Chromium owns the layout: the single-tab header's row height comes from
// the stylesheets, and it must keep the title on the side rail's title band.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';

const resolveDir = fileURLToPath(new URL('.', import.meta.url));

const PAGE = `
  import React from 'react';
  import { flushSync } from 'react-dom';
  import { createRoot } from 'react-dom/client';
  import { PanelRight } from 'lucide-react';
  import { WorkspaceTabStrip } from './WorkspaceTabStrip.tsx';
  window.mixdogDesktop = new Proxy({
    sections: {
      core: async () => false,
      snapshot: async () => ({ status: 'ready', entries: [] }),
      subscribe: () => () => {},
    },
  }, {
    get: (target, name) => name in target ? target[name]
      : String(name).startsWith('subscribe') ? () => () => {} : async () => [],
  });
  const root = createRoot(document.getElementById('pane'));
  const centre = (element) => {
    const box = element.getBoundingClientRect();
    return box.top + box.height / 2;
  };
  // Vertical centres of the header's title glyph, title and end button; on the
  // single title, the boxes of its plate, its name and its ⌄.
  window.__header = (single, working, title = 'Release notes') => {
    const tab = { key: 'tab', title, selection: { kind: 'session', id: 'session-1' } };
    flushSync(() => root.render(
      <div className="pane-cell is-focused">
        <WorkspaceTabStrip
          tabs={[tab]}
          activeKey="tab"
          focused
          single={single}
          workingSessionIds={new Set(working ? ['session-1'] : [])}
          trailing={
            <div className="pane-dock-toggles">
              <button type="button" className="pane-dock-toggle"><PanelRight size={16} /></button>
            </div>
          }
          onSelectTab={() => {}}
          onCloseTab={() => {}}
          onReorderTab={() => {}}
          onNewTask={() => {}}
        />
      </div>
    ));
    const host = document.querySelector(single ? '.workspace-tab-compact-current' : '.workspace-tab.active .workspace-tab-main');
    const glyph = [...host.children].find((child) => child.matches('svg, .progress-spinner-turn'));
    const name = single ? host.querySelector(':scope > span:not(.progress-spinner-turn)') : null;
    const chevron = single ? host.querySelector('.workspace-tab-compact-chevron') : null;
    const box = (element) => {
      if (!element) return null;
      const { left, right, width } = element.getBoundingClientRect();
      return { left, right, width, centre: centre(element) };
    };
    return {
      plate: single ? box(host) : null,
      name: name && { ...box(name), clipped: name.scrollWidth > name.clientWidth },
      chevron: box(chevron),
      working: Boolean(host.querySelector('.progress-spinner-turn')),
      glyphBox: box(glyph),
      glyph: centre(glyph),
      title: centre(host.querySelector(single ? ':scope > span:not(.progress-spinner-turn)' : '.workspace-tab-title')),
      button: centre(document.querySelector('.pane-dock-toggle')),
      rail: centre(document.querySelector('.session-panel-header')),
    };
  };
`;

async function bundle(contents, loader) {
  return build({
    stdin: { contents, resolveDir, loader },
    outfile: 'single-tab-header.out',
    bundle: true,
    write: false,
    format: 'iife',
    jsx: 'automatic',
    logLevel: 'silent',
    plugins: [
      {
        name: 'worker-stub',
        setup(builder) {
          builder.onResolve({ filter: /\?worker$/ }, (args) => ({ path: args.path, namespace: 'worker-stub' }));
          builder.onLoad({ filter: /.*/, namespace: 'worker-stub' }, () => ({
            contents: 'export default class {};',
            loader: 'js',
          }));
        },
      },
    ],
    loader: {
      '.woff': 'dataurl',
      '.woff2': 'dataurl',
      '.ttf': 'dataurl',
      '.svg': 'dataurl',
      '.jpg': 'dataurl',
      '.png': 'dataurl',
    },
  });
}

test('the single-tab header keeps its title and end buttons on the side rail title band, unmoved while the session works, and caps a long name before its ⌄', async () => {
  const [script, styles] = await Promise.all([
    bundle(PAGE, 'tsx'),
    bundle(
      '@import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css"; @import "./pane-layout.css";',
      'css'
    ),
  ]);
  const browser = await puppeteer.launch({
    ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
    headless: true,
  });
  try {
    const tab = await browser.newPage();
    const errors = [];
    tab.on('pageerror', (error) => errors.push(error.message));
    await tab.setViewport({ width: 1280, height: 800 });
    const css = styles.outputFiles.find((file) => file.path.endsWith('.out')).text;
    await tab.setContent(
      `<!doctype html><html><head><style>${css}</style></head><body style="margin:0;display:flex;align-items:flex-start"><div style="width:260px;flex:none"><div class="session-panel-header"><span class="session-panel-title">Sessions</span></div></div><div id="pane" style="width:900px;flex:none"></div></body></html>`
    );
    await tab.addScriptTag({ content: script.outputFiles.find((file) => file.path.endsWith('.out')).text });
    for (const single of [true, false]) {
      const states = [];
      for (const working of [false, true]) {
        const header = await tab.evaluate((s, w) => window.__header(s, w), single, working);
        states.push(header);
        const label = `${single ? 'single' : 'multiple'} tabs, ${working ? 'working' : 'idle'}`;
        // A tab of the run shows the spinner; the single title keeps its glyph.
        assert.equal(header.working, working && !single, `${label}: the glyph slot shows the expected state`);
        for (const part of ['glyph', 'title', 'button']) {
          assert.ok(
            Math.abs(header[part] - header.rail) <= 1,
            `${label}: the ${part} centre ${header[part]} is off the rail title band centre ${header.rail}`
          );
        }
      }
      if (!single) continue;
      const [idle, busy] = states;
      for (const [part, idleBox, busyBox] of [
        ['glyph', idle.glyphBox, busy.glyphBox],
        ['name', idle.name, busy.name],
        ['⌄', idle.chevron, busy.chevron],
      ]) {
        for (const edge of ['left', 'width', 'centre']) {
          assert.ok(
            Math.abs(idleBox[edge] - busyBox[edge]) <= 0.01,
            `single title: the ${part} ${edge} moved from ${idleBox[edge]} to ${busyBox[edge]} when the session started working`
          );
        }
      }
    }
    const long = await tab.evaluate(
      (name) => window.__header(true, false, name),
      'Release notes for the desktop app, the phone app and the relay, with every change since the last version'
    );
    assert.ok(long.plate.width <= 480.5, `a long title's plate is ${long.plate.width}px, over the 480px cap`);
    assert.ok(long.name.clipped, 'the long name ends in an ellipsis');
    assert.ok(long.chevron.width > 0, 'the ⌄ is drawn');
    assert.ok(
      long.chevron.left >= long.name.right && long.chevron.right <= long.plate.right,
      'the ⌄ sits after the cut name, inside the plate'
    );
    assert.ok(Math.abs(long.chevron.centre - long.plate.centre) <= 1, 'the ⌄ stays on the title line');
    assert.deepEqual(errors, []);
  } finally {
    await browser.close();
  }
});
