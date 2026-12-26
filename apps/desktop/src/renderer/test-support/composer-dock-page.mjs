/** The whole dock of a PC conversation or a new task in Chrome, in the user's layout, and beside it the settings page that
 *  shows the same one: `dockPage` opens the page, with `phone` on a phone of that size, `show` draws a scene. The dock's
 *  figures are the page's samples. */
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { appStyles } from './app-styles.mjs';
import { build } from './cached-build.mjs';
import { leftOutLibraries } from './left-out-libraries.mjs';
import { pageAssets } from './page-assets.mjs';
import { warmPage } from './shared-chrome.mjs';

const PAGE = `
import React, { useLayoutEffect, useRef } from 'react';
import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { publishAgentRooms } from './agent-room-store.ts';
import { preloadSessionGoalIsland, PaneContextIndicator, PaneGoalIsland } from './app-snapshot-views.tsx';
import { preloadTurnReview } from './ComposerDock.tsx';
import { ComposerElementActionsProvider } from './composer-element-actions.ts';
import { noteDraftPromotion } from './composer-draft.ts';
import { applyPreset, getComposerLayout, hidingOrder, PLACES, setComposerLayout } from './composer-layout.ts';
import { composerView } from './composer-surface-layout.ts';
import { useZoneFit } from './composer-zone-fit.ts';
import { ZonePlaces } from './composer-zones.tsx';
import { ComposerUsageReadout } from './composer-usage-readout.tsx';
import { ConversationComposerDock, preloadSessionRail } from './conversation-pane-composer-dock.tsx';
import { requestOpenModelPicker } from './model-picker-event.ts';
import { publishInheritedOrchestrationMode } from './orchestration-mode-store.ts';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { publishSessionRailSlot } from './session-rail-layout.ts';
import { ComposerStudioPanel } from './settings/composer-studio.tsx';
import { SurfaceActiveContext } from './surface-activity.ts';
import { installTouchGestures } from './touch-gestures.ts';
import { publishUsageDashboard } from './usage-dashboard-store.ts';
import { storeWorkflowOptions } from './workflow-options-cache.ts';

const PHONE = document.documentElement.hasAttribute('data-mixdog-mobile-tabs');
if (PHONE) installTouchGestures();
const CWD = 'C:/work/app';
const MODEL = {
  provider: 'anthropic-oauth', model: 'claude-opus-5-6', display: 'Claude Opus 5.6',
  effortOptions: [{ value: 'xhigh', label: 'XHigh' }], fastCapable: false, fastEfforts: [], fastPreferred: false,
  modelParameterOptions: [], parameterVariants: [], defaultModelParameters: {}, savedModelParameters: {}, contextWindow: 200000,
};
const now = Date.now();
const agents = ['a', 'b', 'c', 'd'].map((tag) => ({ tag, agent: 'worker', ownerSessionId: 's1', stage: 'running', status: 'running', startedAt: now }));
const files = Array.from({ length: 22 }, (_, index) => ({
  path: 'src/' + index + '.ts', status: 'M', index: ' ', worktree: 'M', untracked: false, conflicted: false, revision: '1:1',
  stagedAdditions: 0, stagedDeletions: 0, unstagedAdditions: index ? 411 : 417, unstagedDeletions: index ? 8 : 7,
  additions: index ? 411 : 417, deletions: index ? 8 : 7,
}));
const branches = {
  workspace: { projectPath: CWD, repoCommonDir: CWD + '/.git', cwd: CWD, worktreeId: null, branch: 'main', baseCommit: 'abc',
    mergeTarget: null, revision: 1, transition: { state: 'idle', txId: null } },
  branches: [{ name: 'main', current: true }], occupancy: [{ branch: 'main', kind: 'current' }], retainedWorktree: null,
};
const answers = {
  getProviderSetup: { oauth: [{ id: MODEL.provider, authenticated: true }] },
  get getSessionUsage() { return scene.cost ? { turns: 1, costUsd: 3.4, costUnpricedTurns: 0, unmeasuredTurns: 0 } : null; },
  getSessionReviewDiff: { supported: true, authoritative: true, complete: true, patch: '', files },
  getTurnReviewDiff: { supported: true, authoritative: true, files: [], patch: '', historyTurns: 1 },
  getProjectBranchMenu: branches,
  getVoiceStatus: { installed: true, enabled: true },
  getBranchMenu: branches,
};
const api = {
  sections: {
    core: async () => false,
    snapshot: async () => ({ status: 'ready', entries: [{ section: 'agentPool', key: null, revision: 1, value: scene.quiet ? [] : agents }] }),
    subscribe: () => () => {},
  },
  listProviderModels: async () => [MODEL],
  gitStatus: async () => ({
    repository: true, root: CWD, branch: 'main', detached: false, unborn: false, upstream: true, upstreamName: 'origin/main',
    remote: true, ahead: 1, behind: 0, operation: '', files, untrackedOmitted: 0,
  }),
  gitReview: async () => ({ repository: true, root: CWD, branch: 'main', base: 'main', files, untrackedOmitted: 0 }),
  searchProjectFiles: async () => ['src/0.ts'],
  invokeCapability: async ({ capability }) => ({ value: answers[capability] ?? null }),
};
window.mixdogDesktop = new Proxy(api, {
  get: (target, name) =>
    name in target ? target[name] : /^(subscribe|on)/.test(String(name)) ? () => () => {} : async () => null,
});

const noop = () => {};
window.stops = 0;
window.usageOpens = 0;
const openUsage = () => { window.usageOpens += 1; };
const elementActions = { openView: noop, openSessions: noop, openUsage, views: [], descriptors: new Map() };
const actions = new Proxy({ composerInvokeResult: (action) => action(), composerAbort: () => { window.stops += 1; } }, { get: (own, name) => own[name] ?? noop });
const WORKFLOWS = ['Default', 'Review', 'Design'];
const offerWorkflows = (count) =>
  storeWorkflowOptions(WORKFLOWS.slice(0, count).map((name, index) => ({ value: name, label: name, active: index === 0 })));
let scene = {};
const lane = (outputTokens) => ({
  sessionId: 's1', provider: MODEL.provider, model: MODEL.model, effort: 'xhigh', busy: true, cwd: CWD,
  workflow: { id: 'Default', name: 'Default' }, orchestrationMode: 'swarm', workspace: branches.workspace,
  ...(scene.todo
    ? { goal: null, todo: { completed: 1, total: 10, phases: [{ name: 'Work', tasks: Array.from({ length: 10 }, (_, index) => ({ content: 'Task ' + index, status: index ? 'pending' : 'completed' })) }] } }
    : { goal: scene.quiet ? null : { id: 'g1', objective: 'Ship it', title: 'Ship it', status: 'active', elapsedMs: 60000, timeUsedMs: 60000, updatedAt: now } }),
  shellJobs: scene.quiet ? null : { count: 1, jobs: [{ taskId: 'j1', command: 'npm test', startedAt: now - 10_000 }] },
  stats: scene.statless ? null : {
    usageReadout: { input: 89900000, cacheRead: 4405000000, cacheWrite: 0, cacheHitShare: 0.98, output: 5100000, requestMs: 1000000, requestOutputTokens: outputTokens },
    currentContextTokens: 84000, currentContextSource: 'last_api_request', currentContextUpdatedAt: now,
  },
  contextWindow: 200000, displayContextWindow: 200000,
});
window.offerUsage = (offered) => publishUsageDashboard({
  rows: [{ id: MODEL.provider, group: 'oauth', authenticated: true, windows: offered ? [
    { label: '5H', usedPct: 12, resetAt: now + 4 * 3600000 }, { label: '7D', usedPct: 72, resetAt: now + 60 * 3600000 },
  ] : [] }],
});
window.offerUsage(true);

const root = createRoot(document.getElementById('root'));
const studio = createRoot(document.getElementById('studio'));
let outputTokens = 84000;
let shows = 0;
let active = true;
const panel = document.createElement('div');
/** The side panel names the conversation in a commit of its own, as SessionRailCard does. */
function SidePanel({ sessionId, draftId }) {
  useLayoutEffect(() => publishSessionRailSlot('', { element: panel, sessionId, draftId }), [sessionId, draftId]);
  useLayoutEffect(() => () => publishSessionRailSlot('', null), []);
  return null;
}
const draw = () => {
  const draft = Boolean(scene.draft);
  const sessionId = draft ? '' : 's1';
  const snapshot = draft
    ? { ...lane(0), sessionId: '', busy: false, workspace: null, stats: null, shellJobs: null, goal: null }
    : lane(outputTokens);
  if (!draft) defaultSessionLaneStore.apply({ sessionId, snapshot });
  root.render(
    <SurfaceActiveContext.Provider value={active}>
    <ComposerElementActionsProvider value={elementActions}>
    <main key={shows} className="conversation" style={{ height: '100%', justifyContent: 'flex-end' }}>
      <ConversationComposerDock
        snapshot={snapshot} routeSnapshot={snapshot} sessionAddress={sessionId} selectedSessionId={sessionId}
        transitioning={false} composerFocusRequest={0} projects={[{ path: CWD, name: 'mixdog', alias: '' }]}
        showProjectSelector={draft} activeProjectPath={CWD} activeProjectLabel="mixdog" onClearProject={noop} onSelectProject={noop}
        promotedDraftId={scene.promoted ? 'd1' : ''}
        draftWorkflow={null} draftOrchestrationMode={draft ? 'swarm' : null} draftModelSelection={null}
        onDraftModelSelection={draft ? noop : undefined} onDraftWorkflow={noop} onDraftOrchestrationMode={noop}
        contextIndicator={<PaneContextIndicator sessionId={sessionId} hidden={false} onViewDetails={noop} />}
        usageReadout={<ComposerUsageReadout snapshot={snapshot} onOpenUsage={openUsage} />}
        goalIsland={<PaneGoalIsland sessionId={sessionId} hidden={false} />}
        paneLeafId="" agentMode={Boolean(scene.room || scene.chat)} draftMode={draft} draftId={draft ? 'd1' : ''} reviewActive dropTargetRef={{ current: null }}
        routeProject={CWD} onOpenSessionDiff={noop} settledItems={[]} openFile={noop} recoveryScope="s1" heldItems={[]}
        hasConversation={!draft}
        island={{ wrapSubmit: (submit) => submit, question: scene.question ?? '',
          approval: scene.approval ? <div className="approval-card">Run it?</div> : null, islandFlash: null, quotaCard: null,
          quotaResume: scene.resume ? { model: 'GPT-6.2-Astra', resetAt: now + 17640000, onCancel: noop } : null }}
        submission={{ goalSubmissionId: '', reviewItems: [{ kind: 'turndone', id: 'done' }], steerItems: [], pendingPromptIds: [],
          holdSlashCommand: noop, actions }}
      />
      {scene.panel && <SidePanel sessionId={sessionId} draftId={draft ? 'd1' : ''} />}
    </main>
    </ComposerElementActionsProvider>
    </SurfaceActiveContext.Provider>
  );
  if (scene.studio) studio.render(<ComposerStudioPanel key={shows} snapshot={snapshot} active />);
};
const frame = () => new Promise((resolve) => requestAnimationFrame(() => resolve()));
/** Until the dock's markup stands still: its reads have landed and its zones are fitted. */
const settled = async () => {
  for (let still = 0, before = ''; still < 6; ) {
    await frame();
    const markup = document.querySelector('.composer-region').innerHTML;
    still = markup === before && !document.querySelector('[data-entry-pending]') ? still + 1 : 0;
    before = markup;
  }
};

/** Draws a scene in the layout that is stored. */
window.reshow = async (next) => {
  scene = next;
  shows += 1;
  flushSync(draw);
  await settled();
  return window.read();
};
/** Changes the scene that is drawn, which stays mounted. */
window.redraw = async (change) => {
  scene = { ...scene, ...change };
  flushSync(draw);
  await settled();
};
window.show = async (next) => {
  active = true;
  if (next.panel) await preloadSessionRail();
  publishAgentRooms(next.room ? [{ id: 's1', agentRoom: { id: 'r1', name: 'Room', members: ['gh'], memberNames: { gh: 'GitHub' } } }] : []);
  const kind = next.draft ? 'new-task' : 'conversation';
  const { preset = PHONE ? 'two' : next.draft ? 'basic' : 'detail', places, hiding } = next;
  const layout = applyPreset(getComposerLayout(kind, PHONE), preset, kind, PHONE);
  const nothing = Object.fromEntries(PLACES.map((place) => [place, []]));
  // One who arranged nothing has stored at most the earlier style.
  if (next.untouched) {
    window.localStorage.clear();
    window.localStorage.setItem('mixdog.desktop.composer-style.v1', next.style ?? 'detail');
  } else setComposerLayout(places ? { ...layout, places: { ...nothing, ...places }, hiding: hiding ?? {} } : layout, kind, PHONE);
  offerWorkflows(next.workflows ?? 1);
  document.getElementById('root').style.width = PHONE ? '' : (next.width ?? 768) + 'px';
  await window.reshow(next);
};
/** The new task on screen becomes the conversation its first message opens, in one commit. */
window.firstSend = () => {
  noteDraftPromotion('d1', 's1');
  scene = { ...scene, promoted: true };
  window.openAnother();
};
/** The composer of the new task goes on to a conversation that was there already. */
window.openAnother = () => {
  scene = { ...scene, draft: false };
  flushSync(draw);
};
window.resize = async (width) => {
  document.getElementById('root').style.width = width + 'px';
  await frame();
  await frame();
};
window.stream = async (tokens) => {
  outputTokens = tokens;
  flushSync(draw);
  await frame();
};
window.settled = settled;
window.offerWorkflows = offerWorkflows;
/** Keeps the pane off screen as a workspace does another tab, or brings it back in one commit. */
window.setActive = (on) => {
  active = on;
  flushSync(draw);
  document.getElementById('root').style.contentVisibility = on ? '' : 'hidden';
};
/** A line of plain boxes instead: boxes has the width of each element that shows. Tells what it hides, and by how much
 *  the rest runs over. */
let plainView;
function PlainLine({ width, boxes }) {
  const line = useRef(null);
  useZoneFit(line, 'below', plainView);
  const box = (id) => (boxes[id] ? <b style={{ display: 'block', flex: 'none', width: boxes[id], height: 20 }} /> : null);
  return (
    <div ref={line} className="composer-zone" data-zone="below" style={{ display: 'flex', width }}>
      <ZonePlaces zone="below" layout={plainView.layout} nodeOf={box} />
    </div>
  );
}
window.plainLine = async (ids, width, boxes) => {
  if (ids) plainView = composerView({ ...getComposerLayout(), hiding: {}, places: { ...applyPreset(getComposerLayout(), 'simple').places, 'below-right': [], 'below-left': [ids] } }, {});
  flushSync(() => studio.render(<PlainLine width={width} boxes={boxes} />));
  await frame();
  await frame();
  const line = document.querySelector('#studio .composer-zone');
  return { hidden: [...line.querySelectorAll('[data-folded]')].map((item) => item.dataset.item), over: Math.max(0, line.scrollWidth - line.clientWidth) };
};
window.hidingOrder = (zone) => hidingOrder(getComposerLayout(), zone);
window.requestModel = requestOpenModelPicker;
/** What each place shows, in order: an element by its id, a line as |, a dot as ·, a capsule of the island in brackets. */
window.read = (root = document.getElementById('root')) => {
  const zones = {};
  const shown = (node) => [node, ...node.querySelectorAll('*')].some((each) => each.checkVisibility({ visibilityProperty: true }));
  for (const zone of root.querySelectorAll('[data-zone]')) {
    const places = {};
    const itemsOf = (holder) =>
      [...holder.querySelectorAll('.composer-item, .composer-separator')].filter(shown)
        .map((item) => ({ line: '|', dot: '·' })[item.dataset.kind] ?? item.dataset.item);
    for (const place of zone.querySelectorAll('[data-place]')) {
      const capsules = zone.dataset.zone === 'island' ? [...place.children] : [place];
      const drawn = capsules.map(itemsOf).filter((items) => items.length > 0).map((items) => items.join(' '));
      if (drawn.length) places[place.dataset.place] = zone.dataset.zone === 'island' ? drawn.map((text) => '[' + text + ']').join(' ') : drawn[0];
    }
    zones[zone.dataset.zone] = places;
  }
  return zones;
};
window.stepOf = (zone, root = document) => Number(root.querySelector('[data-zone="' + zone + '"]').dataset.composerFold ?? 0);
publishInheritedOrchestrationMode('swarm');
window.ready = Promise.all([preloadSessionGoalIsland(), preloadTurnReview()]);
`;

const PHONE_ORIGIN = 'http://mixdog.test';
let assets;
export async function dockPage(t, { phone } = {}) {
  assets ??= build({
    stdin: { contents: PAGE, resolveDir: fileURLToPath(new URL('..', import.meta.url)), loader: 'tsx' },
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
      leftOutLibraries,
    ],
    outfile: 'composer-zones-page.js',
    bundle: true,
    write: false,
    format: 'iife',
    jsx: 'automatic',
    banner: { js: 'globalThis.process = { env: {}, platform: "win32", versions: {} };' },
    define: { 'process.env.NODE_ENV': '"development"' },
    loader: {
      '.woff': 'dataurl',
      '.woff2': 'dataurl',
      '.ttf': 'dataurl',
      '.svg': 'dataurl',
      '.png': 'dataurl',
      '.jpg': 'empty',
      '.webm': 'empty',
    },
  }).then(async ({ outputFiles }) => {
    const text = (kind) => outputFiles.find((file) => file.path.endsWith(kind))?.text ?? '';
    return pageAssets(
      text('.js'),
      `${readFileSync(new URL('../ui/tokens.css', import.meta.url), 'utf8')}\n${await appStyles()}\n${text('.css')}`
    );
  });
  const load = await assets;
  const page = await warmPage(t, { origin: phone ? PHONE_ORIGIN : '' });
  const errors = [];
  page.on('pageerror', (error) => errors.push(String(error)));
  t.after(() => assert.deepEqual(errors, []));
  if (phone)
    await page.setUserAgent('Mozilla/5.0 (Linux; Android 16) AppleWebKit/537.36 Chrome/148.0.0.0 Mobile Safari/537.36');
  await page.setViewport({ width: 1200, height: 700, ...phone, isMobile: Boolean(phone), hasTouch: Boolean(phone) });
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  // A phone's page is what stands above the keyboard, and its settings a page that scrolls.
  const body = phone
    ? '<div id="root" style="height:100vh"></div><div id="settings" style="box-sizing:border-box;height:100vh;padding:20px 16px 32px;overflow-y:auto"><div id="studio" class="mixdog-settings-v2"></div></div>'
    : '<div id="root" style="height:600px"></div><div id="studio" class="mixdog-settings-v2" style="width:900px"></div>';
  const html = `<!doctype html><html data-mixdog-theme="dark"${phone ? ' data-mixdog-mobile-tabs' : ''}><head><meta name="viewport" content="width=device-width, initial-scale=1, minimum-scale=1, maximum-scale=1"></head><body style="margin:0">${body}</body></html>`;
  if (phone) {
    // From an address, so that it can store what a phone stores.
    await page.setRequestInterception(true);
    page.on('request', (request) => request.respond({ contentType: 'text/html', body: html }));
    await page.goto(PHONE_ORIGIN);
  } else await page.setContent(html);
  await load(page);
  await page.evaluate(() => window.ready);
  return page;
}
export const show = (page, scene) =>
  page.evaluate(async (next) => {
    await window.show(next);
    return window.read();
  }, scene);
