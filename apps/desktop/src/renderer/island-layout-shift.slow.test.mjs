// The composer island on a real page with the app's stylesheets: a change in
// the bar or in an open panel moves nothing in the frame it lands, and what it
// displaces is eased to its new place.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';
import { leftOutLibraries } from './test-support/left-out-libraries.mjs';
import { pageAssets } from './test-support/page-assets.mjs';
import { warmPage } from './test-support/shared-chrome.mjs';
import { installVirtualClock, VIRTUAL_CLOCK_ARGS } from './test-support/virtual-clock.mjs';

const resolveDir = fileURLToPath(new URL('.', import.meta.url));

const PAGE = `
  import React from 'react';
  import { flushSync } from 'react-dom';
  import { createRoot } from 'react-dom/client';
  import { ComposerIsland } from './ComposerIsland.tsx';
  import { ISLAND_GLIDE_ID } from './composer-island-layout.ts';
  const h = React.createElement;
  const NOW = Date.now();
  window.__agent = (tag, overrides = {}) => ({
    tag, agent: 'worker', sessionId: 's-' + tag, ownerSessionId: 'lead', provider: 'anthropic', model: 'claude-opus-4-5',
    effort: 'medium', status: 'running', stage: 'running', startedAt: NOW - 60_000,
    turnStartedAt: new Date(NOW - 125_000).toISOString(), todo: { completed: 2, total: 5 }, ...overrides,
  });
  let rows = [];
  let revision = 1;
  const listeners = new Set();
  window.mixdogDesktop = {
    sections: {
      core: async () => false,
      snapshot: async () => ({ status: 'ready', entries: [{ section: 'agentPool', key: null, revision, value: rows }] }),
      subscribe: (listener) => { listeners.add(listener); return () => listeners.delete(listener); },
    },
    invokeCapability: async () => ({ value: null }),
  };
  window.__pool = (next) => {
    rows = next;
    revision += 1;
    const entry = { section: 'agentPool', key: null, revision, value: rows };
    flushSync(() => { for (const listener of [...listeners]) listener({ kind: 'sections', changes: [{ section: 'agentPool', key: null, entry }] }); });
  };
  const segment = (id, text) => h('button', { type: 'button', className: 'composer-island-seg', 'data-probe': id }, text);
  flushSync(() => createRoot(document.getElementById('dock')).render(h(React.Fragment, null,
    h(ComposerIsland, {
      sessionId: 'lead',
      branch: () => segment('branch', 'feature/island-layout'),
      files: segment('files', '12 files'),
      onOpenAgentSession() {},
    }),
    h('form', { className: 'composer', style: { height: '96px' } }))));
  const frame = () => new Promise((resolve) => requestAnimationFrame(() => resolve()));
  window.__glides = () => document.getAnimations().filter((animation) => animation.id === ISLAND_GLIDE_ID);
  // Resting: nothing animates toward an end (the running pulse never ends)
  // and the island's box held for three frames.
  const moving = () => document.getAnimations().some((animation) => animation.effect?.getComputedTiming().endTime !== Infinity);
  window.__calm = async () => {
    let last = '';
    let same = 0;
    const start = performance.now();
    while (same < 3) {
      if (performance.now() - start > 5000) throw new Error('the island never came to rest');
      await frame();
      const box = document.querySelector('.composer-island').getBoundingClientRect();
      const now = moving() ? '' : [box.left, box.top, box.width, box.height].join();
      same = now && now === last ? same + 1 : 0;
      last = now;
    }
  };
  const rect = (node) => { const b = node.getBoundingClientRect(); return [b.left, b.top, b.width, b.height]; };
  // Where everything is painted: boxes with any running glide applied, and the
  // pill's frame (its own layer while it glides).
  window.__painted = () => {
    const island = document.querySelector('.composer-island');
    const out = { island: rect(island), composer: rect(document.querySelector('form.composer')) };
    const box = island.getBoundingClientRect();
    const layer = island.hasAttribute('data-glide') ? getComputedStyle(island, '::before') : null;
    out.frame = [box.left + (layer ? parseFloat(layer.left) : 0), box.right - (layer ? parseFloat(layer.right) : 0)];
    for (const node of island.querySelectorAll('.composer-island-pill [data-probe]')) out['seg:' + node.dataset.probe] = rect(node);
    const head = island.querySelector('.composer-island-phead');
    if (head) out.head = rect(head);
    for (const row of island.querySelectorAll('.agent-pool-row')) {
      const tag = row.dataset.agentTag;
      out['row:' + tag] = rect(row);
      out['copy:' + tag] = rect(row.querySelector('.schedules-row-copy'));
      const mark = row.querySelector('.agent-todo-mark');
      if (mark) out['mark:' + tag] = rect(mark);
    }
    return out;
  };
  // Folds or unfolds the kind line at \`index\` and reads, every frame of the
  // glide that follows, the island's box, its head's and foot's, and the rows
  // of the kinds after it.
  window.__foldFrames = async (index) => {
    await window.__calm();
    const island = document.querySelector('.composer-island');
    const fold = island.querySelectorAll('.composer-island-agent-fold')[index];
    const group = fold.closest('.composer-island-agent-group');
    const later = () => {
      const children = [...group.parentElement.children];
      const next = children.findIndex((child, at) => at > children.indexOf(group) && child.matches('.composer-island-agent-group'));
      return next < 0 ? [] : children.slice(next).flatMap((child) => [...child.querySelectorAll('.agent-pool-row')]);
    };
    const read = () => ({
      island: rect(island),
      head: rect(island.querySelector('.composer-island-phead')),
      foot: rect(island.querySelector('.composer-island-panel-foot')),
      rows: Object.fromEntries(later().map((row) => [row.dataset.agentTag, rect(row)])),
    });
    const frames = [read()];
    fold.click();
    for (let i = 0; i < 24; i += 1) {
      await frame();
      frames.push(read());
    }
    return { frames, glided: frames.some((at, i) => i > 0 && Math.abs(at.island[3] - frames[0].island[3]) > 0.5) };
  };
  // Applies a change, lets its observers run, and reads it painted at the
  // glides' start and at their end.
  window.__change = async (apply) => {
    await window.__calm();
    const before = window.__painted();
    apply();
    // The island's observers (and those their changes wake) have run.
    await new Promise((resolve) => setTimeout(resolve, 0));
    const glides = window.__glides();
    for (const glide of glides) { glide.pause(); glide.currentTime = 0; }
    const start = window.__painted();
    for (const glide of glides) glide.finish();
    await window.__calm();
    return { before, start, end: window.__painted(), glides: glides.length };
  };
`;

// The real tabs of each panel family: a panel of the island's own (shells),
// one a segment carries inside the pill (git), and the Goal drawer.
const PANELS_PAGE = `
  import React from 'react';
  import { flushSync } from 'react-dom';
  import { createRoot } from 'react-dom/client';
  import { ComposerDock } from './ComposerDock.tsx';
  import { SessionGoalIsland } from './SessionGoalIsland.tsx';
  import { defaultSessionLaneStore } from './session-lane-store.ts';
  import { requestDockGitState } from './utility-dock-git-state.ts';
  const id = 'panels';
  const cwd = '/repo/wt';
  const base = { repository: true, branch: 'feature/panels', detached: false, unborn: false, upstream: true,
    upstreamName: 'o/m', remote: true, ahead: 0, behind: 0, operation: '' };
  const changed = (paths) => paths.map((path) => ({ path, status: 'M', additions: 11, deletions: 2 }));
  // Each checkout's status by folder; a folder not listed is a clean one.
  const statuses = { [cwd]: { ...base, root: cwd, files: changed(['a.ts', 'b.ts', 'c.ts']) } };
  const statusOf = (path) => statuses[path] ?? { ...base, root: path, files: [] };
  let statusLatency = 0;
  let statusFails = false;
  let reviewFails = false;
  // The entry's own review read, held unanswered while set; counted as it is asked.
  let reviewHeld = false;
  let heldReviews = 0;
  let reviewItems = [{ kind: 'turndone', id: 'done' }];
  const workspace = { projectPath: '/repo', repoCommonDir: '/repo/.git', cwd, worktreeId: null, branch: 'feature/panels',
    baseCommit: 'abc', mergeTarget: null, revision: 1, transition: { state: 'idle', txId: null } };
  window.mixdogDesktop = new Proxy({
    sections: { core: async () => false, snapshot: async () => ({ status: 'ready', entries: [{ section: 'agentPool', key: null, revision: 1, value: [] }] }), subscribe: () => () => {} },
    // A status read answers what the checkout was when it started, after the time a real git status takes.
    gitStatus: async (path) => { const read = statusOf(path); if (statusLatency) await new Promise((resolve) => setTimeout(resolve, statusLatency)); if (statusFails) throw new Error('fatal: Unable to create index.lock'); return read; },
    gitReview: async (path) => { if (reviewFails) throw new Error('offline'); return { repository: true, root: path, base: 'HEAD', files: statusOf(path).files.map((f) => ({ ...f, untracked: false })) }; },
    invokeCapability: async (request) => {
      if (request.capability === 'getBranchMenu') return { value: { workspace, branches: [], occupancy: [], retainedWorktree: null } };
      if (reviewHeld && request.capability === 'getTurnReviewDiff') {
        heldReviews += 1;
        return new Promise(() => {});
      }
      return { value: { supported: true, authoritative: true, files: [], patch: '', historyTurns: 1 } };
    },
  }, { get: (target, name) => (name in target ? target[name] : String(name).startsWith('subscribe') ? () => () => {} : async () => []) });
  const todo = { phases: [{ name: 'Plan', tasks: ['Read the files', 'Edit three files', 'Check the agents', 'Review the diff', 'Write the summary']
    .map((content, index) => ({ content, status: index === 0 ? 'completed' : index === 1 ? 'in_progress' : 'pending' })) }],
    completed: 1, abandoned: 0, total: 5 };
  const goal = { id: 'g', title: 'Polish the notes', objective: 'Polish the demo notes, keep a long watch running and report what changed once both helper agents have finished.',
    status: 'active', timeUsedMs: 76 * 60_000, startedAt: Date.now() - 76 * 60_000 };
  window.__shells = (commands) => defaultSessionLaneStore.apply({ sessionId: id, snapshot: { sessionId: id, goal, todo,
    shellJobs: { count: commands.length, jobs: commands.map((command, index) => ({ taskId: 'j' + index, command, startedAt: Date.now() - 10000 })) } } });
  window.__shells(['npm test', 'npm run watch']);
  const root = createRoot(document.getElementById('dock'));
  // The session's checkout (its workspace folder), which the Git segment reads.
  let branch = 'feature/panels';
  let project = cwd;
  window.__checkout = (folder) => flushSync(() => root.render(
    React.createElement(ComposerDock, {
      sessionId: id, reviewSessionId: id, goalSubmissionId: '', showProjectSelector: false,
      goalIsland: React.createElement(SessionGoalIsland, { snapshot: { sessionId: id, goal, todo } }),
      reviewItems, reviewActive: true, reviewBusy: false,
      reviewCwd: project, workspace: { ...workspace, branch, cwd: folder }, onOpenSessionDiff: () => {},
      children: React.createElement('form', { className: 'composer', style: { height: '96px' } }),
    })));
  window.__checkout(cwd);
  const frame = () => new Promise((resolve) => requestAnimationFrame(() => resolve()));
  const box = (node) => { const b = node.getBoundingClientRect(); return { left: b.left, top: b.top, right: b.right, bottom: b.bottom, width: b.width, height: b.height }; };
  const shown = (selector) => [...document.querySelectorAll(selector)].find((node) => node.getClientRects().length > 0);
  // The dock's floor (the input's height), then the tab opened from its
  // segment, read each frame from its first laid out one, and closed again.
  window.__openTab = async (trigger, floor) => {
    document.querySelector('form.composer').style.height = floor + 'px';
    for (let i = 0; i < 10; i += 1) await frame();
    const island = document.querySelector('.composer-island');
    const pill = box(island);
    document.querySelector(trigger).click();
    const frames = [];
    // Past the opening's rise and a glide (240 and 200ms).
    for (let i = 0; i < 24; i += 1) {
      await frame();
      // Something in the open tab updates in place, as a clock does.
      if (i === 1) shown('.composer-island :is(.composer-island-pbody, .session-goal-content)').append('');
      const at = box(island);
      // The panel's first part (its head) and its last (the foot, or the list).
      const panel = shown('.composer-island :is(.composer-island-panel, .session-goal-panel)');
      const head = box(panel.firstElementChild);
      const end = box(panel.lastElementChild);
      frames.push({ island: at, overflow: island.scrollHeight - island.clientHeight, head: head.top - at.top, end: at.bottom - end.bottom });
    }
    shown('.composer-island-close').click();
    for (let i = 0; i < 20; i += 1) await frame();
    return { pill, frames, back: box(island), room: parseFloat(island.closest('.composer-island-slot').style.getPropertyValue('--island-panel-room')) };
  };
  // The checkout changes on disk (Git evidence); status reads from then on take latency ms.
  window.__gitChange = (patch, latency = 120) => {
    statusLatency = latency;
    statuses[cwd] = { ...statusOf(cwd), ...patch };
    window.dispatchEvent(new Event('mixdog:git-changed'));
  };
  // A status read of the checkout already under way (another view's).
  window.__statusReadUnderWay = (latency) => {
    statusLatency = latency;
    void requestDockGitState(cwd);
  };
  window.__statusLatency = (latency) => { statusLatency = latency; };
  // The folder's checkout on another branch: the session's workspace names it, Git evidence asks for its status.
  window.__switchBranch = (next, patch) => {
    branch = next;
    window.__checkout(cwd);
    window.__gitChange({ branch: next, ...patch });
  };
  window.__statusFails = (fails) => { statusFails = fails; };
  window.__remount = () => {
    flushSync(() => root.render(null));
    window.__checkout(cwd);
  };
  // The checkout committed and pushed while the island was away; it mounts again on a new
  // turn whose entry review stays out, its status reads failing with \`fails\`. Read once no segment is undecided,
  // or after 2s.
  window.__remountClean = async (fails) => {
    for (let i = 0; i < 10; i += 1) await frame();
    statuses[cwd] = { ...statusOf(cwd), files: [], ahead: 0 };
    statusFails = fails;
    reviewHeld = true;
    flushSync(() => root.render(null));
    reviewItems = [{ kind: 'user', id: 'u-next', text: 'next' }, { kind: 'turndone', id: 'done-next' }];
    window.__checkout(cwd);
    const reserves = () => [...document.querySelectorAll('.composer-island-pill [data-island-pending]')];
    const start = performance.now();
    while (reserves().length && performance.now() - start < 2000) await frame();
    for (let i = 0; i < 10; i += 1) await frame();
    const pill = document.querySelector('.composer-island-pill');
    const content = [...pill.querySelectorAll('.composer-island-seg')].filter((node) => node.getClientRects().length);
    const end = Math.max(...content.map((node) => node.getBoundingClientRect().right));
    return {
      heldReviews,
      reserves: reserves().map((node) => node.dataset.islandPending + ' ' + node.getBoundingClientRect().width),
      files: Boolean(document.querySelector('.composer-island-pill .turn-review-segment')),
      git: Boolean(document.querySelector('.composer-island-pill .composer-island-git')),
      trailing: pill.getBoundingClientRect().right - parseFloat(getComputedStyle(pill).paddingRight) - end,
    };
  };
  // The phone goes to the background while a turn runs (its caches drop) and comes back to a mounted-anew island on a
  // later stretch of the transcript, the entry's review read out. Every frame of its first ones, as painted.
  window.__returnFromBackground = async () => {
    for (let i = 0; i < 10; i += 1) await frame();
    window.dispatchEvent(new Event('mixdog:idle-reclaim'));
    reviewHeld = true;
    statusLatency = 120;
    flushSync(() => root.render(null));
    reviewItems = [{ kind: 'user', id: 'u-next', text: 'next' }, { kind: 'turndone', id: 'done-next' }];
    const wide = (selector) => document.querySelector('.composer-island-pill ' + selector)?.getBoundingClientRect().width ?? 0;
    const parts = () => {
      const pill = document.querySelector('.composer-island-pill');
      const boxes = [...pill.children].filter((node) => node.getClientRects().length).map((node) => ({ empty: !node.querySelector('svg, span') && !node.matches('.composer-island-divider'), box: box(node) }));
      return {
        branch: wide('.composer-island-seg-branch .composer-island-seg-text') > 0,
        files: wide('.turn-review-segment') > 0,
        git: wide('.composer-island-git') > 0,
        holes: boxes.filter(({ empty, box: at }) => empty && at.width > 0).map(({ box: at }) => at.width),
        width: box(document.querySelector('.composer-island')).width,
      };
    };
    window.__checkout(cwd);
    const frames = [parts()];
    for (let i = 0; i < 30; i += 1) {
      await frame();
      frames.push(parts());
    }
    return { heldReviews, frames };
  };
  // The session mounted anew in a folder whose changes were never read, the reads failing until told otherwise.
  window.__openUnread = (folder) => {
    reviewFails = true;
    project = folder;
    flushSync(() => root.render(null));
    window.__checkout(folder);
  };
  window.__reviewsAnswer = () => {
    reviewFails = false;
    window.dispatchEvent(new Event('mixdog:git-changed'));
  };
  window.__slot = async () => {
    for (let i = 0; i < 40; i += 1) await frame();
    const slot = document.querySelector('.composer-island-slot');
    return {
      slot: box(slot).height,
      own: box(slot.querySelector('.composer-island-stage')).height,
      files: Boolean(slot.querySelector('.turn-review-segment')),
      undecided: slot.querySelectorAll('[data-island-pending]').length,
    };
  };
  // Another checkout's status as git reads it.
  window.__folderStatus = (folder, patch) => { statuses[folder] = { ...statusOf(folder), ...patch }; };
  // Every frame as it is about to be painted (read in its animation frame), from before act() until settled() has
  // held for 40 frames; one that never does is an error.
  window.__watch = async (act, settled) => {
    for (let i = 0; i < 10; i += 1) await frame();
    const read = () => ({
      island: box(document.querySelector('.composer-island')),
      git: Boolean(document.querySelector('.composer-island-pill .composer-island-git')),
      files: Boolean(document.querySelector('.composer-island-pill .turn-review-segment')),
      panel: Boolean(shown('.composer-island-git-panel')),
    });
    const frames = [read()];
    let rest = 0;
    let stop = false;
    const painted = () => requestAnimationFrame(() => {
      const at = read();
      frames.push(at);
      rest = settled(at) ? rest + 1 : 0;
      if (!stop) painted();
    });
    painted();
    act();
    const start = performance.now();
    while (rest < 40 && performance.now() - start < 15_000) await frame();
    stop = true;
    if (rest < 40) throw new Error('the island never settled: ' + JSON.stringify(frames.at(-1)));
    return frames;
  };
`;

let built = null;
function bundles() {
  built ??= (async () => {
    const plugins = [
      {
        name: 'worker-stub',
        setup(builder) {
          builder.onResolve({ filter: /\?worker$/ }, (args) => ({ path: args.path, namespace: 'worker-stub' }));
          builder.onLoad({ filter: /.*/, namespace: 'worker-stub' }, () => ({ contents: 'export default class {};' }));
        },
      },
      leftOutLibraries,
    ];
    const loader = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl', '.png': 'dataurl' };
    const bundle = (contents, kind) =>
      build({
        stdin: { contents, resolveDir, loader: kind },
        outfile: 'island-layout-shift.out',
        bundle: true,
        write: false,
        format: 'iife',
        jsx: 'automatic',
        logLevel: 'silent',
        plugins,
        loader: { ...loader, '.jpg': 'dataurl', '.webm': 'empty' },
      });
    const [script, panels, styles] = await Promise.all([
      bundle(PAGE, 'tsx'),
      bundle(PANELS_PAGE, 'tsx'),
      bundle('@import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css";', 'css'),
    ]);
    const [js, panelsJs, css] = [script, panels, styles].map(
      ({ outputFiles }) => outputFiles.find((file) => file.path.endsWith('.out')).text
    );
    return { js: pageAssets(js, css), panelsJs: pageAssets(panelsJs, css) };
  })();
  return built;
}
const launch = (options) => puppeteer.launch({ ...options, args: VIRTUAL_CLOCK_ARGS });

const SURFACES = [
  { name: 'desktop', viewport: { width: 1280, height: 800 }, phone: false },
  { name: 'phone 360', viewport: { width: 360, height: 740, isMobile: true, hasTouch: true }, phone: true },
];

async function islandPage(t, surface, script = 'js') {
  const { [script]: load } = await bundles();
  const page = await warmPage(t, { launch });
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  t.after(() => assert.deepEqual(errors, []));
  await page.setViewport(surface.viewport);
  await page.setContent(
    `<!doctype html><html${surface.phone ? ' data-mixdog-mobile-tabs' : ''}><head></head><body><section class="conversation" id="pane"><div class="fill"></div><div class="composer-region" id="dock"></div></section></body></html>`
  );
  await installVirtualClock(page);
  await load(
    page,
    `#pane { position: fixed; inset: 0; display: flex; flex-direction: column; }
    #pane > .fill { flex: 1 1 0; min-height: 0; }
    #dock { flex: none; width: 100%; max-width: 760px; margin: 0 auto; padding: 0 12px 12px; }`
  );
  return page;
}

for (const [label, fails] of [
  ['a clean checkout', false],
  ['a failed status read', true],
]) {
  test(`bar (phone 412): a remount, its entry review still out, leaves no room for segments decided absent (${label})`, async (t) => {
    const page = await islandPage(
      t,
      { name: 'phone 412', viewport: { width: 412, height: 915, isMobile: true, hasTouch: true }, phone: true },
      'panelsJs'
    );
    await page.waitForSelector('.composer-island-pill .composer-island-git');
    await page.waitForSelector('.composer-island-pill .turn-review-segment');
    const read = await page.evaluate((statusFails) => window.__remountClean(statusFails), fails);
    assert.ok(read.heldReviews > 0, 'the entry review is still out');
    assert.ok(!read.files && !read.git, 'the changes and Git segments are absent');
    assert.deepEqual(read.reserves, [], 'no segment stays undecided');
    assert.ok(read.trailing <= 1, `the pill keeps ${read.trailing}px of blank after its last segment`);
  });
}

for (const surface of SURFACES) {
  test(`bar (${surface.name}): back from the background, its entry review still out, the island shows its last known branch, files and Git from the first frame`, async (t) => {
    const page = await islandPage(t, surface, 'panelsJs');
    await page.waitForSelector('.composer-island-pill .composer-island-git');
    await page.waitForSelector('.composer-island-pill .turn-review-segment');
    const { heldReviews, frames } = await page.evaluate(() => window.__returnFromBackground());
    assert.ok(heldReviews > 0, 'the entry review is still out');
    for (const [index, frame] of frames.entries()) {
      assert.deepEqual(
        { ...frame, width: undefined },
        { branch: true, files: true, git: true, holes: [], width: undefined },
        `frame ${index}`
      );
      assert.equal(frame.width, frames[0].width, `frame ${index}: the pill's width moved`);
    }
  });
}
