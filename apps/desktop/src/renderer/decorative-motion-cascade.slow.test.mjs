// @test-exclusive: the writes must start within 100 ms of the timeline origin.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import puppeteer from 'puppeteer-core';
import { freshPage } from './test-support/shared-chrome.mjs';
import React, { act } from 'react';
import { appStyles } from './test-support/app-styles.mjs';
import { installTestDom } from './test-support/test-dom.mjs';

installTestDom(null);
const { createRoot } = await import('react-dom/client');
const { LiveActivity } = await import('./transcript-status.tsx');
const { TextShimmer } = await import('./transcript-primitives.tsx');
const { ProgressSpinner } = await import('./ProgressSpinner.tsx');
const { build } = await import('./test-support/cached-build.mjs');

/** A component's markup as the app renders it. */
async function markup(element) {
  const host = document.createElement('div');
  document.body.append(host);
  const root = createRoot(host);
  await act(async () => root.render(element));
  const html = host.innerHTML;
  await act(async () => root.unmount());
  host.remove();
  return html;
}

const RUNNING_TURN = { active: true, mode: 'thinking', startedAt: Date.now() - 2_000 };
const band = await markup(React.createElement(LiveActivity, { snapshot: { spinner: RUNNING_TURN } }));
const persistentBand = document.createElement('div');
persistentBand.innerHTML = await markup(
  React.createElement(LiveActivity, { snapshot: { effort: 'persistent', spinner: RUNNING_TURN } })
);
const persistentMark = persistentBand.querySelector('.live-activity-persistent').outerHTML;
const heading = await markup(React.createElement(TextShimmer, { text: 'Fix the dock', active: true }));
const spinner = await markup(React.createElement(ProgressSpinner, { size: 14 }));
const DOTS =
  `<span class="turn-status-dots">${'<span class="hop-dot"></span>'.repeat(3)}</span>` +
  `<span class="mx-chat-dots">${'<i class="hop-dot"></i>'.repeat(3)}</span>` +
  `<span class="agent-room-dots">${'<i class="hop-dot"></i>'.repeat(3)}</span>` +
  '<span class="composer-island-pulse"></span>' +
  '<span class="mx-handoff-line" data-state="working"><span class="mx-bot-sent-dot"></span></span>' +
  '<div class="session-rail"><ul class="composer-island-jobs"><li><span class="sidebar-resource-icon"></span></li></ul></div>' +
  spinner +
  persistentMark;
const row = (attrs = '') =>
  `<div class="transcript-virtual-row" ${attrs}><div class="transcript-virtual-row-content" data-tag="Thinking">${band}${DOTS}</div></div>`;
const dock = (active) =>
  `<aside class="utility-dock"><div class="utility-dock-pane stable-surface-layer" data-surface-active="${active}"><div class="agent-session-heading"><h2>${heading}</h2></div>${DOTS}</div></aside>`;
const studio = (active) =>
  `<div class="studio-root stable-surface-preserved" data-surface-active="${active}">${spinner}<div class="studio-tile studio-tile--pending" style="position:relative;width:200px;height:160px"><div class="studio-tile-open" style="position:relative;width:200px;height:160px"></div><div class="studio-pending-foot"><div class="studio-pending-bar studio-pending-bar--idle"><span></span></div></div></div></div>`;

// Each context: its markup and whether its loops must run.
const CONTEXTS = {
  visible: { html: row(), runs: true },
  'row outside the range': { html: row('data-offscreen="true"'), runs: false },
  parked: { html: `<div data-conversation-parked="true">${row()}</div>`, runs: false },
  retained: { html: `<div data-retained="">${row()}</div>`, runs: false },
  'dock: open, agents view': { html: dock('true'), runs: true },
  'dock: closed or another view': { html: dock('false'), runs: false },
  'Studio: shown': { html: studio('true'), runs: true },
  'Studio: behind another tab': { html: studio('false'), runs: false },
};
const PAGE = Object.entries(CONTEXTS)
  .map(([name, context]) => `<section data-context="${name}">${context.html}</section>`)
  .join('');

async function launch(t) {
  // Without a GPU Chrome draws 60 frames a second whatever the machine's screen: a loop then steps once a frame, which on a
  // faster screen it does not.
  const page = await freshPage(t, {
    launch: (options) => puppeteer.launch({ ...options, args: ['--disable-gpu'] }),
  });
  await page.setViewport({ width: 1200, height: 900 });
  const lazy = await Promise.all(
    ['ui/tokens.css', 'agent-rooms.css', 'session-rail.css', 'session-browser-surfaces.css'].map((sheet) =>
      readFile(new URL(sheet, import.meta.url), 'utf8')
    )
  );
  await page.setContent(
    `<!doctype html><html data-mixdog-theme="dark"><head><style>${await appStyles()}\n${lazy.join('\n')}</style></head><body>${PAGE}</body></html>`
  );
  return page;
}

let motionSyncBundle;
async function addMotionSync(page) {
  motionSyncBundle ??= build({
    entryPoints: [new URL('./decorative-motion-sync.ts', import.meta.url).pathname.replace(/^\/(\w:)/, '$1')],
    bundle: true,
    format: 'iife',
    globalName: 'motionSync',
    write: false,
  });
  const bundle = await motionSyncBundle;
  await page.addScriptTag({ content: bundle.outputFiles[0].text });
}

test('running loops take no main-thread frame, though a React root listens for every event', async (t) => {
  const page = await launch(t);
  await addMotionSync(page);
  const react = await build({
    stdin: {
      contents: "export { createRoot } from 'react-dom/client'; export { createElement } from 'react';",
      resolveDir: import.meta.dirname,
    },
    bundle: true,
    format: 'iife',
    globalName: 'react',
    define: { 'process.env.NODE_ENV': '"production"' },
    write: false,
  });
  await page.addScriptTag({ content: react.outputFiles[0].text });
  const loops = await page.evaluate(async () => {
    window.motionSync.installDecorativeMotionSync();
    const host = document.createElement('div');
    document.body.append(host);
    window.react.createRoot(host).render(window.react.createElement('i', { id: 'mounted' }));
    while (!document.getElementById('mounted')) await new Promise(requestAnimationFrame);
    const running = document.getAnimations().filter((animation) => animation.playState === 'running');
    await Promise.all(running.map((animation) => animation.ready));
    // The count starts on a still page: a loop's start delay ends once, with frames of its own, and so does the mount.
    const started = Math.max(...running.map(({ startTime, effect }) => startTime + effect.getComputedTiming().delay));
    while (document.timeline.currentTime <= started) await new Promise(requestAnimationFrame);
    for (let left = 5; left > 0; left -= 1) await new Promise(requestAnimationFrame);
    return running.map((animation) => animation.effect.getComputedTiming().duration);
  });
  assert.ok(loops.length > 10, `${loops.length} loops run`);
  const cdp = await page.createCDPSession();
  await cdp.send('Performance.enable');
  const recalcs = async () =>
    (await cdp.send('Performance.getMetrics')).metrics.find(({ name }) => name === 'RecalcStyleCount').value;
  // Every loop passes the end of an iteration meanwhile.
  const whileLooping = async () => {
    const before = await recalcs();
    await sleep(Math.max(...loops) + 200);
    return (await recalcs()) - before;
  };
  // A loop's own frame comes back with every iteration; one the page still owed at the start of the count comes once.
  const taken = (await whileLooping()) && (await whileLooping());
  assert.equal(taken, 0, 'style recalculations while only loops ran');
});
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
