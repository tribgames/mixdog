// The user's layout around a PC's composer, drawn by the whole dock in Chrome: places, folding, a new task's pickers.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { appStyles } from './test-support/app-styles.mjs';
import { build } from './test-support/cached-build.mjs';
import { pageAssets } from './test-support/page-assets.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

const PAGE = `
import React from 'react';
import { flushSync } from 'react-dom';
import { createRoot } from 'react-dom/client';
import { preloadSessionGoalIsland, PaneContextIndicator, PaneGoalIsland } from './app-snapshot-views.tsx';
import { preloadTurnReview } from './ComposerDock.tsx';
import { applyPreset, getComposerLayout, hidingOrder, setComposerLayout } from './composer-layout.ts';
import { ComposerUsageReadout } from './composer-usage-readout.tsx';
import { ConversationComposerDock } from './conversation-pane-composer-dock.tsx';
import { requestOpenModelPicker } from './model-picker-event.ts';
import { defaultSessionLaneStore } from './session-lane-store.ts';
import { publishUsageDashboard } from './usage-dashboard-store.ts';
import { storeWorkflowOptions } from './workflow-options-cache.ts';

const CWD = 'C:/work/app';
const MODEL = {
  provider: 'anthropic-oauth', model: 'claude-opus-5', display: 'Claude Opus 5',
  effortOptions: [{ value: 'high', label: 'High' }], fastCapable: false, fastEfforts: [], fastPreferred: false,
  modelParameterOptions: [], parameterVariants: [], defaultModelParameters: {}, savedModelParameters: {}, contextWindow: 200000,
};
const now = Date.now();
const agents = ['a', 'b'].map((tag) => ({ tag, agent: 'worker', ownerSessionId: 's1', stage: 'running', status: 'running', startedAt: now }));
const files = Array.from({ length: 12 }, (_, index) => ({
  path: 'src/' + index + '.ts', status: 'M', index: ' ', worktree: 'M', untracked: false, conflicted: false, revision: '1:1',
  stagedAdditions: 0, stagedDeletions: 0, unstagedAdditions: 30, unstagedDeletions: 4, additions: 30, deletions: 4,
}));
const branches = {
  workspace: { projectPath: CWD, repoCommonDir: CWD + '/.git', cwd: CWD, worktreeId: null, branch: 'main', baseCommit: 'abc',
    mergeTarget: null, revision: 1, transition: { state: 'idle', txId: null } },
  branches: [{ name: 'main', current: true }], occupancy: [{ branch: 'main', kind: 'current' }], retainedWorktree: null,
};
const answers = {
  getProviderSetup: { oauth: [{ id: MODEL.provider, authenticated: true }] },
  getSessionReviewDiff: { supported: true, authoritative: true, complete: true, patch: '', files },
  getTurnReviewDiff: { supported: true, authoritative: true, files: [], patch: '', historyTurns: 1 },
  getProjectBranchMenu: branches,
  getBranchMenu: branches,
};
const api = {
  sections: {
    core: async () => false,
    snapshot: async () => ({ status: 'ready', entries: [{ section: 'agentPool', key: null, revision: 1, value: agents }] }),
    subscribe: () => () => {},
  },
  listProviderModels: async () => [MODEL],
  gitStatus: async () => ({
    repository: true, root: CWD, branch: 'main', detached: false, unborn: false, upstream: true, upstreamName: 'origin/main',
    remote: true, ahead: 1, behind: 0, operation: '', files, untrackedOmitted: 0,
  }),
  gitReview: async () => ({ repository: true, root: CWD, branch: 'main', base: 'main', files, untrackedOmitted: 0 }),
  invokeCapability: async ({ capability }) => ({ value: answers[capability] ?? null }),
};
window.mixdogDesktop = new Proxy(api, {
  get: (target, name) =>
    name in target ? target[name] : /^(subscribe|on)/.test(String(name)) ? () => () => {} : async () => null,
});

const noop = () => {};
const actions = new Proxy({ composerInvokeResult: (action) => action() }, { get: (own, name) => own[name] ?? noop });
const WORKFLOWS = ['Default', 'Review', 'Design'];
const lane = (outputTokens) => ({
  sessionId: 's1', provider: MODEL.provider, model: MODEL.model, effort: 'high', busy: true, cwd: CWD,
  workflow: { id: 'Default', name: 'Default' }, orchestrationMode: 'swarm', workspace: branches.workspace,
  goal: { id: 'g1', objective: 'Ship it', title: 'Ship it', status: 'active', elapsedMs: 60000, timeUsedMs: 60000, updatedAt: now },
  shellJobs: { count: 1, jobs: [{ taskId: 'j1', command: 'npm test', startedAt: now }] },
  stats: {
    usageReadout: { input: 3100000, cacheRead: 4400000, cacheWrite: 86000, output: 12000, requestMs: 1000000, requestOutputTokens: outputTokens },
    currentContextTokens: 84000, currentContextSource: 'last_api_request', currentContextUpdatedAt: now,
  },
  contextWindow: 200000, displayContextWindow: 200000,
});
publishUsageDashboard({
  rows: [{ id: MODEL.provider, group: 'oauth', authenticated: true, windows: [
    { label: '5H', usedPct: 12, resetAt: now + 4 * 3600000 }, { label: '7D', usedPct: 72, resetAt: now + 60 * 3600000 },
  ] }],
});

const root = createRoot(document.getElementById('root'));
let outputTokens = 84000;
let scene = {};
let shows = 0;
const draw = () => {
  const draft = Boolean(scene.draft);
  const sessionId = draft ? '' : 's1';
  const snapshot = draft
    ? { ...lane(0), sessionId: '', busy: false, workspace: null, stats: null, shellJobs: null, goal: null }
    : lane(outputTokens);
  if (!draft) defaultSessionLaneStore.apply({ sessionId, snapshot });
  root.render(
    <main key={shows} className="conversation" style={{ height: '100%', justifyContent: 'flex-end' }}>
      <ConversationComposerDock
        snapshot={snapshot} routeSnapshot={snapshot} sessionAddress={sessionId} selectedSessionId={sessionId}
        transitioning={false} composerFocusRequest={0} projects={[{ path: CWD, name: 'app', alias: '' }]}
        showProjectSelector={draft} activeProjectPath={CWD} activeProjectLabel="app" onClearProject={noop} onSelectProject={noop}
        draftWorkflow={null} draftOrchestrationMode={draft ? 'swarm' : null} draftModelSelection={null}
        onDraftModelSelection={draft ? noop : undefined} onDraftWorkflow={noop} onDraftOrchestrationMode={noop}
        contextIndicator={<PaneContextIndicator sessionId={sessionId} hidden={false} onViewDetails={noop} />}
        usageReadout={<ComposerUsageReadout snapshot={snapshot} onOpenUsage={noop} />}
        goalIsland={<PaneGoalIsland sessionId={sessionId} hidden={false} />}
        paneLeafId="" draftMode={draft} draftId={draft ? 'd1' : ''} reviewActive dropTargetRef={{ current: null }}
        routeProject={CWD} onOpenSessionDiff={noop} settledItems={[]} openFile={noop} recoveryScope="s1" heldItems={[]}
        hasConversation={!draft}
        island={{ wrapSubmit: (submit) => submit, approval: null, islandFlash: null, quotaCard: null,
          quotaResume: scene.resume ? { model: 'GPT', resetAt: now + 17640000, onCancel: noop } : null }}
        submission={{ goalSubmissionId: '', reviewItems: [{ kind: 'turndone', id: 'done' }], steerItems: [], pendingPromptIds: [],
          holdSlashCommand: noop, actions }}
      />
    </main>
  );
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

window.show = async (next) => {
  scene = next;
  shows += 1;
  const { preset = 'detail', places, hiding } = next;
  const layout = applyPreset(getComposerLayout(), preset);
  setComposerLayout(places ? { ...layout, places: { ...applyPreset(layout, 'simple').places, 'island-mid': [], 'below-right': [], ...places }, hiding: hiding ?? {} } : layout);
  storeWorkflowOptions(WORKFLOWS.slice(0, next.workflows ?? 1).map((name, index) => ({ value: name, label: name, active: index === 0 })));
  document.getElementById('root').style.width = (next.width ?? 768) + 'px';
  flushSync(draw);
  await settled();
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
window.hidingOrder = (zone) => hidingOrder(getComposerLayout(), zone);
window.requestModel = requestOpenModelPicker;
/** What each place shows, in order: an element by its id, a line as |, a dot as ·, a capsule of the island in brackets. */
window.read = () => {
  const zones = {};
  const shown = (node) => [node, ...node.querySelectorAll('*')].some((each) => each.checkVisibility({ visibilityProperty: true }));
  for (const zone of document.querySelectorAll('[data-zone]')) {
    const places = {};
    const itemsOf = (holder) =>
      [...holder.children].filter(shown).map((item) => ({ line: '|', dot: '·' })[item.dataset.kind] ?? item.dataset.item);
    for (const place of zone.querySelectorAll('[data-place]')) {
      const capsules = zone.dataset.zone === 'island' ? [...place.children] : [place];
      const drawn = capsules.map(itemsOf).filter((items) => items.length > 0).map((items) => items.join(' '));
      if (drawn.length) places[place.dataset.place] = zone.dataset.zone === 'island' ? drawn.map((text) => '[' + text + ']').join(' ') : drawn[0];
    }
    zones[zone.dataset.zone] = places;
  }
  return zones;
};
window.stepOf = (zone) => Number(document.querySelector('[data-zone="' + zone + '"]').dataset.composerFold ?? 0);
window.ready = Promise.all([preloadSessionGoalIsland(), preloadTurnReview()]);
`;

let assets;
async function dockPage(t) {
  assets ??= build({
    stdin: { contents: PAGE, resolveDir: fileURLToPath(new URL('.', import.meta.url)), loader: 'tsx' },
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
    outfile: 'composer-zones-page.js',
    bundle: true,
    write: false,
    format: 'iife',
    jsx: 'automatic',
    banner: { js: 'globalThis.process = { env: {}, platform: "win32", versions: {} };' },
    define: { 'process.env.NODE_ENV': '"development"' },
    loader: { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl', '.png': 'dataurl' },
  }).then(async ({ outputFiles }) => {
    const text = (kind) => outputFiles.find((file) => file.path.endsWith(kind))?.text ?? '';
    return pageAssets(text('.js'), `${await appStyles()}\n${text('.css')}`);
  });
  const load = await assets;
  const page = await freshPage(t);
  const errors = [];
  page.on('pageerror', (error) => errors.push(String(error)));
  t.after(() => assert.deepEqual(errors, []));
  await page.setViewport({ width: 1200, height: 700 });
  await page.emulateMediaFeatures([{ name: 'prefers-reduced-motion', value: 'reduce' }]);
  await page.setContent(
    '<!doctype html><html data-mixdog-theme="dark"><head></head><body style="margin:0"><div id="root" style="height:600px"></div></body></html>'
  );
  await load(page);
  await page.evaluate(() => window.ready);
  return page;
}
const show = (page, scene) =>
  page.evaluate(async (next) => {
    await window.show(next);
    return window.read();
  }, scene);

test('the default layout: one island, a field of one row, the readouts and the route with its model under it', async (t) => {
  const page = await dockPage(t);
  assert.deepEqual(await show(page, {}), {
    island: { 'island-mid': '[goal agents shells | branch files git]' },
    below: { 'below-left': 'tokens · speed · cache', 'below-right': 'route | model context' },
  });
  const boxes = await page.evaluate(() => {
    const box = (selector) => document.querySelector(selector).getBoundingClientRect();
    const gap = (left, right) => Math.round(box(right).left - box(left).right);
    const item = (id) => `[data-item="${id}"] > *`;
    return {
      steps: [window.stepOf('island'), window.stepOf('below')],
      frame: box('.composer-island').width === box('.composer-island-pill').width,
      field: box('form.composer').height,
      gaps: [
        gap(item('goal'), item('agents')),
        gap(item('route'), '[data-item="line:2"]'),
        gap('[data-item="line:2"]', item('model')),
      ],
    };
  });
  assert.deepEqual(boxes, { steps: [0, 0], frame: true, field: 42, gaps: [2, 2, 2] });
});

test("a layout of one's own: every element stands in its place, capsule and order, whoever draws it", async (t) => {
  const page = await dockPage(t);
  const shown = await show(page, {
    width: 1000,
    places: {
      'island-start': [['model', 'context']],
      'island-mid': [['goal'], ['tokens', 'dot:1', 'usage']],
      'island-end': [['git']],
      'composer-left': [['branch', 'line:1', 'cost', 'line:2', 'route']],
      'composer-right': [['files']],
      'below-left': [['shells', 'dot:2', 'agents']],
      'below-right': [['speed']],
    },
  });
  assert.deepEqual(shown, {
    island: { 'island-start': '[model context]', 'island-mid': '[goal] [tokens · usage]', 'island-end': '[git]' },
    // `cost` has nothing to tell, so one of the two lines around it goes too.
    composer: { 'composer-left': 'branch | route', 'composer-right': 'files' },
    below: { 'below-left': 'shells · agents', 'below-right': 'speed' },
  });
  const field = await page.evaluate(() => ({
    height: document.querySelector('form.composer').getBoundingClientRect().height,
    plusFirst:
      document.querySelector('.composer-tool').getBoundingClientRect().right <=
      document.querySelector('[data-item="branch"] > *').getBoundingClientRect().left,
    sendLast:
      document.querySelector('.composer-primary-actions').getBoundingClientRect().left >=
      document.querySelector('[data-item="files"] > *').getBoundingClientRect().right,
  }));
  assert.deepEqual(field, { height: 88, plusFirst: true, sendLast: true });
  await show(page, { places: { 'below-right': [['model']] } });
  assert.equal(await page.$eval('form.composer', (form) => form.getBoundingClientRect().height), 42);
});

test('each zone folds through the six steps, then hides in its own order, and nothing changes place', async (t) => {
  const page = await dockPage(t);
  const places = {
    'island-start': [['agents', 'usage']],
    'island-end': [['shells', 'files', 'git']],
    'below-left': [['usage:claude', 'tokens', 'dot:1', 'speed']],
    'below-right': [['route', 'line:1', 'model', 'context']],
  };
  const sweep = await page.evaluate(async (own) => {
    await window.show({
      width: 1160,
      places: own,
      hiding: { below: ['context', 'tokens', 'speed', 'route', 'usage:claude', 'model'] },
    });
    const widths = [];
    for (let width = 1160; width >= 160; width -= 12) widths.push(width);
    const sample = async (width) => {
      await window.resize(width);
      const zones = {};
      for (const zone of ['island', 'below']) {
        const node = document.querySelector(`[data-zone="${zone}"]`);
        const boxes = [...node.querySelectorAll('.composer-item > *')].filter((each) => each.getClientRects().length);
        const edge = document.querySelector('form.composer').getBoundingClientRect();
        zones[zone] = {
          step: window.stepOf(zone),
          hidden: [...node.querySelectorAll('.composer-item[data-folded]')].map((item) => item.dataset.item),
          shown: window.read()[zone],
          out: boxes.some((each) => {
            const box = each.getBoundingClientRect();
            return box.left < edge.left - 0.5 || box.right > edge.right + 0.5;
          }),
        };
      }
      return { width, ...zones };
    };
    const down = [];
    for (const width of widths) down.push(await sample(width));
    await window.resize(1160);
    return {
      down,
      back: window.read(),
      full: down[0],
      order: { island: window.hidingOrder('island'), below: window.hidingOrder('below') },
    };
  }, places);
  for (const zone of ['island', 'below']) {
    const seen = sweep.down.map((sample) => sample[zone]);
    assert.deepEqual([...new Set(seen.map(({ step }) => step))], [0, 1, 2, 3, 4, 5], `${zone}: every step, in turn`);
    for (const { step, hidden } of seen) {
      if (step < 5) assert.deepEqual(hidden, [], `${zone}: nothing hides before the last step`);
      assert.deepEqual(
        [...hidden].sort(),
        sweep.order[zone].slice(0, hidden.length).sort(),
        `${zone}: hides in its order`
      );
    }
    assert.ok(seen.at(-1).hidden.length > 0, `${zone}: the narrowest hides something`);
    const names = (places) => Object.entries(places).map(([place, text]) => [place, text.match(/[a-z:]+/g) ?? []]);
    const home = new Map(names(seen[0].shown));
    for (const { shown, hidden } of seen) {
      for (const [place, ids] of names(shown)) {
        assert.deepEqual(
          ids,
          home.get(place).filter((id) => !hidden.includes(id)),
          `${zone}: ${place} keeps its elements in order`
        );
      }
    }
  }
  assert.deepEqual(
    sweep.down
      .filter((sample) => sample.width >= 300 && (sample.island.out || sample.below.out))
      .map(({ width }) => width),
    [],
    'nothing leaves the composer’s width'
  );
  assert.deepEqual(sweep.back, { island: sweep.full.island.shown, below: sweep.full.below.shown });
});

test("a new task's pickers stand where the layout has them, the rest at the start of below left, and none hides", async (t) => {
  const page = await dockPage(t);
  assert.deepEqual(await show(page, { draft: true }), {
    island: { 'island-mid': '[branch]' },
    below: { 'below-left': 'project', 'below-right': 'route | model context' },
  });
  assert.deepEqual(await show(page, { draft: true, places: { 'below-right': [['model']] } }), {
    island: {},
    below: { 'below-left': 'project route branch', 'below-right': 'model' },
  });
  assert.deepEqual(
    await show(page, { draft: true, places: { 'island-end': [['branch']], 'composer-left': [['model', 'route']] } }),
    {
      island: { 'island-end': '[branch]' },
      composer: { 'composer-left': 'model route' },
      below: { 'below-left': 'project' },
    }
  );
  await show(page, { draft: true, workflows: 2 });
  const narrow = await page.evaluate(async () => {
    await window.resize(210);
    return window.read();
  });
  assert.deepEqual(narrow, {
    island: { 'island-mid': '[branch]' },
    below: { 'below-left': 'project', 'below-right': 'route' },
  });
});

test("the workflow's name shows from the second workflow on, in every preset and a new task's picker alike", async (t) => {
  const page = await dockPage(t);
  const label = () => page.$eval('[data-item="route"] .composer-route-label', (node) => node.innerText.trim());
  const own = { 'composer-left': [['route']] };
  for (const scene of [{ preset: 'detail' }, { preset: 'two' }, { places: own }]) {
    for (const [workflows, words] of [
      [1, 'Swarm'],
      [2, 'Default · Swarm'],
      [3, 'Default · Swarm'],
    ]) {
      for (const draft of [false, true]) {
        await show(page, { ...scene, workflows, draft });
        assert.equal(await label(), words, JSON.stringify({ ...scene, workflows, draft }));
      }
    }
  }
  // These two leave the route out, so a new task alone shows it.
  for (const preset of ['simple', 'basic']) {
    await show(page, { preset, workflows: 2, draft: true });
    assert.equal(await label(), 'Default · Swarm', preset);
  }
  await page.click('[data-item="route"] .composer-route-label');
  assert.deepEqual(
    await page.$$eval('.composer-route-choices [role="group"]', (groups) =>
      groups.map((group) => group.getAttribute('aria-label'))
    ),
    ['Workflow', 'Delegation mode'],
    'the picker offers both'
  );
});

test('a segment outside the island opens its panel in the island’s place, and an empty island takes no room for it', async (t) => {
  const page = await dockPage(t);
  await show(page, { places: { 'below-left': [['goal', 'shells']], 'below-right': [['files', 'model']] } });
  const read = () =>
    page.evaluate(() => {
      const island = document.querySelector('.composer-island');
      const composer = document.querySelector('form.composer').getBoundingClientRect();
      return {
        mode: island.dataset.mode,
        gap: Math.round(composer.top - island.getBoundingClientRect().bottom),
        dock: document.querySelector('.composer-region').getBoundingClientRect().height,
      };
    });
  const rest = await read();
  assert.equal(rest.mode, 'pill');
  for (const [id, panel] of [
    ['goal', '.session-goal-drawer'],
    ['shells', '.composer-island-panel'],
    ['files', '.turn-review-files-panel'],
  ]) {
    await page.click(`[data-zone="below"] [data-item="${id}"] button`);
    await page.waitForFunction((selector) => document.querySelector(selector)?.getClientRects().length > 0, {}, panel);
    await page.evaluate(() => window.settled());
    assert.deepEqual(await read(), { mode: 'panel', gap: 12, dock: rest.dock }, id);
    await page.keyboard.press('Escape');
    await page.waitForFunction(() => document.querySelector('.composer-island').dataset.mode === 'pill');
  }
});

test('a waiting quota resume shows whatever the layout, and a model it leaves out still opens from elsewhere', async (t) => {
  const page = await dockPage(t);
  const shown = await show(page, { resume: true, places: { 'below-left': [['goal']] } });
  assert.deepEqual(shown, { island: { 'island-mid': '[quota-resume]' }, below: { 'below-left': 'goal' } });
  await page.evaluate(() => window.resize(180));
  assert.deepEqual((await page.evaluate(() => window.read())).island, { 'island-mid': '[quota-resume]' });
  assert.equal(await page.evaluate(() => window.requestModel()), true, 'the request is answered');
  await page.waitForSelector('.route-sheet-flyout, .route-sheet');
  const sheet = await page.$eval('.route-sheet', (node) => node.getBoundingClientRect().toJSON());
  assert.ok(sheet.width > 0 && sheet.top > 100, `the sheet stands at the composer: ${JSON.stringify(sheet)}`);
});

test('typing and a streamed speed read no box of the zones', async (t) => {
  const page = await dockPage(t);
  await show(page, {});
  await page.focus('form.composer textarea');
  const reads = await page.evaluate(() => {
    window.zoneReads = 0;
    const own = Element.prototype.getBoundingClientRect;
    Element.prototype.getBoundingClientRect = function read() {
      if (this.closest?.('[data-zone]')) window.zoneReads += 1;
      return own.call(this);
    };
    return window.zoneReads;
  });
  assert.equal(reads, 0);
  await page.keyboard.type('hello there');
  assert.equal(await page.evaluate(() => window.zoneReads), 0, 'typing');
  const before = await page.$eval('[data-item="speed"]', (node) => node.textContent);
  await page.evaluate(() => window.stream(97_000));
  await page.evaluate(() => window.settled());
  assert.notEqual(await page.$eval('[data-item="speed"]', (node) => node.textContent), before, 'the speed moved on');
  assert.equal(await page.evaluate(() => window.zoneReads), 0, 'streaming');
});
