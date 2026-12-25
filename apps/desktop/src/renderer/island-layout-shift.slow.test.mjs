// The composer island on a real page with the app's stylesheets: a change in
// the bar or in an open panel moves nothing in the frame it lands, and what it
// displaces is eased to its new place.
import assert from 'node:assert/strict';
import test, { after } from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';
import { leftOutLibraries } from './test-support/left-out-libraries.mjs';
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

/** Every key of both snapshots whose box differs by more than half a pixel. */
function moved(a, b, keys = Object.keys(a)) {
  return keys
    .filter((key) => a[key] && b[key])
    .filter((key) => a[key].some((value, index) => Math.abs(value - b[key][index]) > 0.5))
    .map((key) => `${key} ${a[key].map(Math.round)} -> ${b[key].map(Math.round)}`);
}

/** The pill's width through the frames, to half a pixel, each run of equal ones once. */
function widthRuns(frames) {
  return frames
    .map((frame) => Math.round(frame.island.width * 2) / 2)
    .filter((width, index, all) => index === 0 || width !== all[index - 1]);
}

let shared = null;
function sharedBrowser() {
  shared ??= (async () => {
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
        // The dock's import graph reaches main/remote-access-window.ts, whose electron import is dynamic and never runs here.
        external: ['electron'],
        loader: { ...loader, '.jpg': 'dataurl', '.webm': 'empty' },
      });
    const [script, panels, styles] = await Promise.all([
      bundle(PAGE, 'tsx'),
      bundle(PANELS_PAGE, 'tsx'),
      bundle('@import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css";', 'css'),
    ]);
    const browser = await puppeteer.launch({
      ...(process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: 'chrome' }),
      headless: true,
      args: VIRTUAL_CLOCK_ARGS,
    });
    return {
      browser,
      js: script.outputFiles.find((file) => file.path.endsWith('.out')).text,
      panelsJs: panels.outputFiles.find((file) => file.path.endsWith('.out')).text,
      css: styles.outputFiles.find((file) => file.path.endsWith('.out')).text,
    };
  })();
  return shared;
}
after(async () => {
  if (shared) await (await shared).browser.close();
});

const SURFACES = [
  { name: 'desktop', viewport: { width: 1280, height: 800 }, phone: false },
  { name: 'phone 360', viewport: { width: 360, height: 740, isMobile: true, hasTouch: true }, phone: true },
];

async function islandPage(t, surface, script = 'js') {
  const { browser, css, ...scripts } = await sharedBrowser();
  const js = scripts[script];
  const page = await browser.newPage();
  t.after(() => page.close());
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  t.after(() => assert.deepEqual(errors, []));
  await page.setViewport(surface.viewport);
  await page.setContent(
    `<!doctype html><html${surface.phone ? ' data-mixdog-mobile-tabs' : ''}><head><style>${css}
      #pane { position: fixed; inset: 0; display: flex; flex-direction: column; }
      #pane > .fill { flex: 1 1 0; min-height: 0; }
      #dock { flex: none; width: 100%; max-width: 760px; margin: 0 auto; padding: 0 12px 12px; }
    </style></head><body><section class="conversation" id="pane"><div class="fill"></div><div class="composer-region" id="dock"></div></section></body></html>`
  );
  await installVirtualClock(page);
  await page.addScriptTag({ content: js });
  return page;
}

for (const surface of SURFACES) {
  test(`bar (${surface.name}): a segment arriving, leaving or gaining a digit settles at once without glide animations`, async (t) => {
    const page = await islandPage(t, surface);
    const neighbours = ['seg:branch', 'seg:files', 'frame'];
    const cases = [
      ['the agents segment arrives', () => window.__pool([window.__agent('a')])],
      [
        'its count gains a digit',
        () => window.__pool(Array.from({ length: 10 }, (_, index) => window.__agent(`a${index}`))),
      ],
      ['the agents segment leaves', () => window.__pool([])],
    ];
    for (const [label, apply] of cases) {
      const { before, start, end, glides } = await page.evaluate(
        (body) => window.__change(new Function(`return (${body})()`)),
        apply.toString()
      );
      assert.equal(glides, 0, `${label}: no glide animations run`);
      assert.deepEqual(moved(start, end, neighbours), [], `${label}: settled without a second jump`);
      assert.deepEqual(moved(before, end, ['composer']), [], `${label}: the composer stays`);
      assert.ok(
        Math.abs(end.island[1] + end.island[3] - (before.island[1] + before.island[3])) <= 0.5,
        `${label}: the island stays anchored above the composer`
      );
    }
  });

  test(`bar (${surface.name}): a commit that leaves a commit to push keeps the Git segment in every frame and moves the pill once; the push takes it away once`, async (t) => {
    const page = await islandPage(t, surface, 'panelsJs');
    await page.waitForSelector('.composer-island-pill .composer-island-git');
    await page.waitForSelector('.composer-island-pill .turn-review-segment');
    const frames = await page.evaluate(() =>
      window.__watch(
        () => window.__gitChange({ files: [], ahead: 1 }),
        (at) => !at.files
      )
    );
    assert.ok(frames[0].git && frames[0].files, 'Git and the changed files are shown before the commit');
    assert.ok(!frames.at(-1).files, 'the changed files have left');
    const gone = frames.filter((frame) => !frame.git).length;
    assert.equal(gone, 0, `the Git segment left for ${gone} of ${frames.length} frames`);
    const widths = widthRuns(frames);
    assert.ok(widths.length <= 2, `the pill moved more than once: ${widths.join(' -> ')}`);
    const pushed = await page.evaluate(() =>
      window.__watch(
        () => window.__gitChange({ ahead: 0 }),
        (at) => !at.git
      )
    );
    const presence = pushed.map((frame) => frame.git).filter((git, i, all) => i === 0 || git !== all[i - 1]);
    assert.deepEqual(presence, [true, false], 'the push takes the Git segment away once');
  });

  test(`agents panel (${surface.name}): rows arriving or leaving resize immediately without glide animations while a failing row stays in place`, async (t) => {
    const page = await islandPage(t, surface);
    await page.evaluate(() => window.__pool([window.__agent('first')]));
    await page.click('.composer-island-seg-agents');
    // The panel's height change once settled: one row's height, either way.
    const cases = [
      ['a row arrives', () => window.__pool([window.__agent('first'), window.__agent('second')]), 1, true],
      [
        'a running row fails and stays in place',
        () => window.__pool([window.__agent('first', { status: 'failed', stage: 'failed' }), window.__agent('second')]),
        0,
        false,
      ],
      ['a row leaves', () => window.__pool([window.__agent('second')]), -1, true],
    ];
    for (const [label, apply, rowsAdded, changes] of cases) {
      const { before, start, end, glides } = await page.evaluate(
        (body) => window.__change(new Function(`return (${body})()`)),
        apply.toString()
      );
      const kept = Object.keys(before).filter((key) => /^(island|head|row:|copy:|mark:)/.test(key) && key in end);
      assert.equal(glides, 0, `${label}: no glide animations run`);
      assert.deepEqual(moved(start, end, kept), [], `${label}: settled without a second jump`);
      assert.deepEqual(moved(before, end, ['composer']), [], `${label}: the composer stays`);
      assert.ok(
        Math.abs(end.island[1] + end.island[3] - (before.island[1] + before.island[3])) <= 0.5,
        `${label}: the panel stays anchored above the composer`
      );
      if (!changes) {
        const rows = Object.keys(before).filter((key) => /^(island|head|row:)/.test(key) && key in end);
        assert.deepEqual(moved(before, end, rows), [], `${label}: keeps every row in place`);
      } else {
        for (const key of kept.filter((entry) => entry.startsWith('row:'))) {
          assert.ok(
            Math.abs(end[key][0] - before[key][0]) <= 0.5 &&
              Math.abs(end[key][2] - before[key][2]) <= 0.5 &&
              Math.abs(end[key][3] - before[key][3]) <= 0.5,
            `${label}: ${key} kept its horizontal geometry and height`
          );
        }
      }
      // One row's stride in the list (its height and the gap after it).
      const both = before['row:first'] && before['row:second'] ? before : end;
      const rowHeight = Math.abs(both['row:second'][1] - both['row:first'][1]);
      assert.ok(
        Math.abs(end.island[3] - before.island[3] - rowsAdded * rowHeight) <= 1,
        `${label}: the panel settles ${rowsAdded} row(s) taller: ${before.island[3]} -> ${end.island[3]}`
      );
    }
  });

  test(`agents panel (${surface.name}): a kind whose first agent leaves keeps its place: the rows after it stay where they were`, async (t) => {
    const page = await islandPage(t, surface);
    await page.evaluate(() =>
      window.__pool([
        window.__agent('w1', { startedAt: Date.now() - 300_000 }),
        window.__agent('r2', { agent: 'reviewer', startedAt: Date.now() - 200_000 }),
        window.__agent('w3', { startedAt: Date.now() - 100_000 }),
      ])
    );
    await page.click('.composer-island-seg-agents');
    const { before, start, end } = await page.evaluate(() =>
      window.__change(() =>
        window.__pool([
          window.__agent('r2', { agent: 'reviewer', startedAt: Date.now() - 200_000 }),
          window.__agent('w3', { startedAt: Date.now() - 100_000 }),
        ])
      )
    );
    assert.deepEqual(moved(start, end), [], 'settled without a second jump');
    assert.deepEqual(
      moved(before, end, ['row:w3', 'row:r2', 'composer']),
      [],
      'the rows after it and the composer stay'
    );
  });

  test(`agents panel (${surface.name}): the times in sight tick, those scrolled out wait, and are right once scrolled to`, async (t) => {
    const page = await islandPage(t, surface);
    // Rows out of sight keep the time they opened with: the clock stands still from before the click until it is read.
    await page.evaluate(() => {
      window.__pool(Array.from({ length: 40 }, (_, index) => window.__agent(`w${index}`)));
      window.virtualClock.hold();
    });
    await page.click('.composer-island-seg-agents');
    const [opened, ticked, scrolled] = await page.evaluate(async () => {
      const pass = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
      const frame = () => new Promise((resolve) => requestAnimationFrame(resolve));
      const list = document.querySelector('.composer-island-agents');
      // Each row's time in seconds, whether it stands in the list's box, and the seconds since the first reading.
      const start = Date.now();
      const read = () => {
        const box = list.getBoundingClientRect();
        const times = [...list.querySelectorAll('.agent-pool-row time')].map((time) => {
          const { top, bottom } = time.getBoundingClientRect();
          const [minutes, seconds] = time.textContent.split(':').map(Number);
          return { seen: bottom > box.top && top < box.bottom, seconds: minutes * 60 + seconds };
        });
        return { times, passed: (Date.now() - start) / 1000 };
      };
      const readings = [read()];
      window.virtualClock.release();
      await pass(5_000);
      readings.push(read());
      list.scrollTop = list.scrollHeight;
      await frame();
      await frame();
      await frame();
      readings.push(read());
      return readings;
    });
    const present = (at, index) => {
      const late = opened.times[index].seconds + at.passed - at.times[index].seconds;
      return Math.abs(late) <= 1.5;
    };
    const seen = ticked.times.filter((time) => time.seen).length;
    assert.ok(seen > 3 && seen < 40, `${seen} of 40 rows in sight`);
    for (const [index, time] of ticked.times.entries()) {
      if (time.seen) assert.ok(present(ticked, index), `row ${index}, in sight, ticks`);
      else assert.equal(time.seconds, opened.times[index].seconds, `row ${index}, out of sight, waits`);
    }
    assert.ok(scrolled.times[39].seen && !ticked.times[39].seen, 'the last row came into sight');
    for (const [index, time] of scrolled.times.entries()) {
      if (time.seen) assert.ok(present(scrolled, index), `row ${index}, scrolled to, is right`);
    }
  });

  test(`agents panel (${surface.name}): folding or unfolding a kind moves only the body's room: the foot and head ride the island's edges, the foot and the later kinds' rows never move`, async (t) => {
    const page = await islandPage(t, surface);
    await page.evaluate(() =>
      window.__pool([
        window.__agent('r1', { agent: 'reviewer' }),
        window.__agent('r2', { agent: 'reviewer' }),
        window.__agent('w1'),
        window.__agent('w2'),
        window.__agent('w3'),
      ])
    );
    await page.click('.composer-island-seg-agents');
    for (const label of ['fold', 'unfold']) {
      const { frames, glided } = await page.evaluate(() => window.__foldFrames(0));
      assert.ok(glided, `${label}: the island's height changes`);
      const [first] = frames;
      assert.ok(Object.keys(first.rows).length === 3, `${label}: the later kind's rows are read`);
      for (const [index, at] of frames.entries()) {
        const where = `${label}, frame ${index}`;
        const bottom = (box) => box[1] + box[3];
        assert.ok(Math.abs(bottom(at.foot) - bottom(at.island)) <= 0.5, `${where}: the foot off the island's bottom`);
        assert.ok(Math.abs(at.head[1] - at.island[1]) <= 0.5, `${where}: the head off the island's top`);
        assert.deepEqual(moved({ foot: first.foot }, { foot: at.foot }), [], `${where}: the foot moved`);
        assert.deepEqual(moved(first.rows, at.rows), [], `${where}: a later kind's row moved`);
      }
    }
  });

  test(`agents panel (${surface.name}): a row's state, clock or list overflow moves no other row's columns`, async (t) => {
    const page = await islandPage(t, surface);
    await page.evaluate(() => window.__pool(['a', 'b', 'c'].map((tag) => window.__agent(tag))));
    await page.click('.composer-island-seg-agents');
    const cases = [
      [
        'b is queued instead of running a clock',
        `() => window.__pool([window.__agent('a'), window.__agent('b', { status: 'queued', stage: 'queued' }), window.__agent('c')])`,
        ['a', 'c'],
      ],
      [
        "a's clock passes the hour",
        `() => window.__pool([window.__agent('a', { turnStartedAt: new Date(Date.now() - 3_700_000).toISOString() }), window.__agent('b', { status: 'queued', stage: 'queued' }), window.__agent('c')])`,
        ['b', 'c'],
      ],
      [
        'the list grows past its room and scrolls',
        `() => window.__pool([window.__agent('a'), window.__agent('b', { status: 'queued', stage: 'queued' }), window.__agent('c'), ...Array.from({ length: 9 }, (_, i) => window.__agent('x' + i))])`,
        ['a', 'b', 'c'],
      ],
    ];
    for (const [label, body, tags] of cases) {
      const { before, end } = await page.evaluate(
        (source) => window.__change(new Function(`return (${source})()`)),
        body
      );
      const keys = tags.flatMap((tag) => [`copy:${tag}`, `mark:${tag}`]).filter((key) => before[key]);
      // Rows may move as a whole (the panel grows); their columns may not move within them.
      const relative = (snapshot) =>
        Object.fromEntries(
          keys.map((key) => {
            const row = snapshot[`row:${key.split(':')[1]}`];
            const box = snapshot[key];
            return [key, [box[0] - row[0], box[2], box[3]]];
          })
        );
      assert.deepEqual(moved(relative(before), relative(end)), [], `${label}: the other rows' columns stay`);
    }
  });
}

test('Git segment: a switch to a clean folder never shows the Git segment of the folder left', async (t) => {
  const page = await islandPage(t, SURFACES[0], 'panelsJs');
  await page.waitForSelector('.composer-island-pill .composer-island-git');
  const clean = '/repo/wt-clean';
  // There and back once, so the clean folder's changes (none) are known when the switch is made again.
  await page.evaluate(
    (folder) =>
      window.__watch(
        () => window.__checkout(folder),
        (at) => !at.git
      ),
    clean
  );
  await page.evaluate(() =>
    window.__watch(
      () => window.__checkout('/repo/wt'),
      (at) => at.git
    )
  );
  const frames = await page.evaluate(
    (folder) =>
      window.__watch(
        () => {
          window.__statusLatency(120);
          window.__checkout(folder);
        },
        (at) => !at.git
      ),
    clean
  );
  assert.ok(frames[0].git, 'the Git segment is shown in the folder with changes');
  const kept = frames.slice(1).filter((frame) => frame.git).length;
  assert.equal(kept, 0, `the clean folder showed a Git segment for ${kept} frames`);
  const widths = widthRuns(frames);
  assert.ok(widths.length === 2 && widths[1] < widths[0], `the pill did not close up once: ${widths.join(' -> ')}`);
});

test('Git segment: a switch to a folder known to have only commits to push keeps the Git segment in every frame', async (t) => {
  const page = await islandPage(t, SURFACES[0], 'panelsJs');
  await page.waitForSelector('.composer-island-pill .composer-island-git');
  const ahead = '/repo/wt-ahead';
  await page.evaluate((folder) => window.__folderStatus(folder, { ahead: 1 }), ahead);
  // There and back once, so the folder's changes (none) and its status are known when the switch is made again. The
  // changed files' segment is the project's, not the checkout's: it stays through every switch.
  await page.evaluate(
    (folder) =>
      window.__watch(
        () => window.__checkout(folder),
        (at) => at.git
      ),
    ahead
  );
  await page.evaluate(() =>
    window.__watch(
      () => window.__checkout('/repo/wt'),
      (at) => at.git
    )
  );
  const frames = await page.evaluate(
    (folder) =>
      window.__watch(
        () => {
          window.__statusLatency(120);
          window.__checkout(folder);
        },
        (at) => at.git
      ),
    ahead
  );
  assert.ok(frames.at(-1).git, 'the folder with a commit to push shows the Git segment');
  const lost = frames.filter((frame) => !frame.git).length;
  assert.equal(lost, 0, `the Git segment left for ${lost} of ${frames.length} frames`);
  const widths = widthRuns(frames);
  assert.equal(widths.length, 1, `the pill's width moved: ${widths.join(' -> ')}`);
});

test('Git segment: a commit while the Git tab is open keeps the segment and its tab in every frame', async (t) => {
  const page = await islandPage(t, SURFACES[0], 'panelsJs');
  await page.waitForSelector('.composer-island-pill .composer-island-git');
  await page.waitForSelector('.composer-island-pill .turn-review-segment');
  await page.click('.composer-island-git-main');
  await page.waitForSelector('.composer-island-git-panel');
  // The changes answer at once; the status read that says a commit waits takes a real read's time.
  const frames = await page.evaluate(() =>
    window.__watch(
      () => window.__gitChange({ files: [], ahead: 1 }),
      (at) => !at.files
    )
  );
  assert.ok(frames[0].panel, 'the Git tab is open before the commit');
  assert.ok(!frames.at(-1).files, 'the changed files have left');
  const lost = frames.filter((frame) => !frame.git || !frame.panel).length;
  assert.equal(lost, 0, `the Git segment or its tab left for ${lost} of ${frames.length} frames`);
});

test('Git segment: a status read already under way when the commit lands does not decide it', async (t) => {
  const page = await islandPage(t, SURFACES[0], 'panelsJs');
  await page.waitForSelector('.composer-island-pill .composer-island-git');
  await page.waitForSelector('.composer-island-pill .turn-review-segment');
  const frames = await page.evaluate(() =>
    window.__watch(
      () => {
        // Started before the commit: it answers the checkout as it was (nothing to push).
        window.__statusReadUnderWay(300);
        window.__gitChange({ files: [], ahead: 1 }, 300);
      },
      (at) => !at.files
    )
  );
  assert.ok(!frames.at(-1).files, 'the changed files have left');
  const gone = frames.filter((frame) => !frame.git).length;
  assert.equal(gone, 0, `the Git segment left for ${gone} of ${frames.length} frames`);
});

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

test('on a crowded phone a first changes read that fails lets the height kept for its line go; a later one brings the files in', async (t) => {
  const page = await islandPage(
    t,
    { name: 'phone 230', viewport: { width: 230, height: 740 }, phone: true },
    'panelsJs'
  );
  await page.waitForSelector('.composer-island-pill .composer-island-git');
  await page.waitForSelector('.composer-island-pill .turn-review-segment');
  const { rested, failed, read } = await page.evaluate(async () => {
    const rested = await window.__slot();
    window.__folderStatus('/repo/unread', {
      files: ['a.ts', 'b.ts', 'c.ts'].map((path) => ({ path, status: 'M', additions: 11, deletions: 2 })),
    });
    window.__openUnread('/repo/unread');
    const failed = await window.__slot();
    window.__reviewsAnswer();
    return { rested, failed, read: await window.__slot() };
  });
  assert.equal(failed.undecided, 0, 'the failed read decides');
  assert.equal(failed.files, false);
  // Two lines, one without the files and Git.
  assert.ok(failed.slot < rested.slot - 20, `the slot is let go: ${rested.slot} -> ${failed.slot}`);
  assert.ok(Math.abs(failed.slot - failed.own) <= 1, JSON.stringify(failed));
  assert.deepEqual(read, rested);
});

test('Git segment: another branch in the same folder never shows the commits of the branch left, though its status read fails', async (t) => {
  const page = await islandPage(t, SURFACES[1], 'panelsJs');
  await page.waitForSelector('.composer-island-pill .composer-island-git');
  await page.evaluate(() =>
    window.__watch(
      () => window.__gitChange({ files: [], ahead: 1 }),
      (at) => !at.files
    )
  );
  const seen = await page.evaluate(async () => {
    const git = () => Boolean(document.querySelector('.composer-island-pill .composer-island-git'));
    const kept = git();
    window.__statusFails(true);
    const lost = await window.__watch(
      () => window.__switchBranch('other', { ahead: 2 }),
      (at) => !at.git
    );
    window.__remount();
    const remounted = git();
    window.__statusFails(false);
    const read = await window.__watch(
      () => window.__gitChange({}),
      (at) => at.git
    );
    return { kept, lost: lost.slice(1).filter((at) => at.git).length, remounted, read: read.at(-1).git };
  });
  assert.deepEqual(seen, { kept: true, lost: 0, remounted: false, read: true });
});

test('Git segment: a status read that fails keeps the commit to push it showed, over a remount too', async (t) => {
  const page = await islandPage(t, SURFACES[1], 'panelsJs');
  await page.waitForSelector('.composer-island-pill .composer-island-git');
  await page.evaluate(() =>
    window.__watch(
      () => window.__gitChange({ files: [], ahead: 1 }),
      (at) => !at.files
    )
  );
  const shown = await page.evaluate(async () => {
    const git = () => Boolean(document.querySelector('.composer-island-pill .composer-island-git'));
    window.__statusFails(true);
    const frames = await window.__watch(
      () => window.__gitChange({}),
      (at) => at.git
    );
    window.__remount();
    const first = git();
    const again = await window.__watch(
      () => window.__gitChange({}),
      (at) => at.git
    );
    return { first, lost: [...frames, ...again].filter((at) => !at.git).length };
  });
  assert.deepEqual(shown, { first: true, lost: 0 });
});

test("the island's one-line rows stand on the 32px pitch, agents' and shells' alike, and a shell's Stop (12px) or Dismiss (16px) is a mark in the strong ink", async (t) => {
  const agents = await islandPage(t, SURFACES[0]);
  await agents.evaluate(() => window.__pool(['a', 'b'].map((tag) => window.__agent(tag))));
  await agents.click('.composer-island-seg-agents');
  await agents.waitForSelector('.composer-island-panel .agent-pool-row');
  const agentRows = await agents.$$eval('.composer-island-panel .agent-pool-row', (rows) =>
    rows.map((row) => row.getBoundingClientRect().height)
  );
  assert.ok(agentRows.length === 2);
  for (const height of agentRows) assert.ok(Math.abs(height - 32) <= 0.5, `an agent row ${height}px`);
  const shells = await islandPage(t, SURFACES[0], 'panelsJs');
  await shells.waitForSelector('.composer-island-seg-shell');
  await shells.click('.composer-island-seg-shell');
  await shells.waitForSelector('.composer-island-panel .composer-island-row');
  const read = await shells.evaluate(() => {
    const probe = document.createElement('span');
    probe.style.color = 'var(--mx-text)';
    document.querySelector('.composer-island-panel').append(probe);
    const strong = getComputedStyle(probe).color;
    probe.remove();
    return {
      strong,
      rows: [...document.querySelectorAll('.composer-island-panel .composer-island-row')].map(
        (row) => row.getBoundingClientRect().height
      ),
      marks: [...document.querySelectorAll('.composer-island-panel .composer-island-row-actions > [data-icon]')].map(
        (button) => {
          const svg = button.querySelector('svg').getBoundingClientRect();
          return { icon: button.dataset.icon, size: [svg.width, svg.height], color: getComputedStyle(button).color };
        }
      ),
    };
  });
  assert.ok(read.rows.length === 2 && read.marks.length > 0, JSON.stringify(read));
  for (const height of read.rows) assert.ok(Math.abs(height - 32) <= 0.5, `a shell row ${height}px`);
  for (const mark of read.marks) {
    // Stop's filled square at the 12px state marks' size, so it weighs no more than the row's clock.
    const size = mark.icon === 'stop' ? 12 : 16;
    assert.deepEqual(mark.size, [size, size], "a shell mark's size");
    assert.equal(mark.color, read.strong, "a shell mark's ink at rest");
  }
});

test('a command too long for a narrow pane is cut on its one line, its icon, clock and button on the row centre', async (t) => {
  const page = await islandPage(t, { viewport: { width: 440, height: 800 } }, 'panelsJs');
  await page.evaluate(() =>
    window.__shells([
      'Start-Sleep -Milliseconds 1900 -Verbose -ErrorAction Stop; Get-Content queue.log',
      'powershell -NoProfile -ExecutionPolicy Bypass -File D:\\work\\logs\\queue.ps1',
    ])
  );
  await page.waitForSelector('.composer-island-seg-shell');
  await page.click('.composer-island-seg-shell');
  await page.waitForSelector('.composer-island-panel .composer-island-row');
  const rows = await page.$$eval('.composer-island-panel .composer-island-row', (nodes) =>
    nodes.map((row) => {
      const middle = (node) => {
        const box = node.getBoundingClientRect();
        return (box.top + box.bottom) / 2;
      };
      const name = row.querySelector('.composer-island-shell-command');
      const parts = { icon: '.sidebar-resource-icon', clock: '.agent-activity-elapsed', button: '[data-icon="stop"]' };
      return {
        height: row.getBoundingClientRect().height,
        cut: name.scrollWidth > name.clientWidth,
        shifted: Object.keys(parts).filter(
          (part) => Math.abs(middle(row.querySelector(parts[part])) - middle(row)) > 0.5
        ),
      };
    })
  );
  assert.deepEqual(rows, Array(2).fill({ height: 32, cut: true, shifted: [] }));
});

test('each panel family opens at its final size and place, and closes back to the pill where it was', async (t) => {
  const page = await islandPage(t, SURFACES[0], 'panelsJs');
  for (const [family, trigger] of [
    ['a panel of its own (shells)', '.composer-island-seg-shell'],
    ['a panel carried in the pill (git)', '.composer-island-git-main'],
    ['the Goal drawer', '.session-goal-trigger'],
  ]) {
    await t.test(family, async () => {
      // A tall room first, then a floor so high the panel is held under its
      // content: the room the panel opens into moved while the pill rested.
      const free = await page.evaluate((selector) => window.__openTab(selector, 96), trigger);
      const natural = free.frames[0].island.height;
      const floor = 96 + free.room - natural + 40;
      const held = await page.evaluate((selector, height) => window.__openTab(selector, height), trigger, floor);
      assert.ok(
        held.frames[0].island.height < natural - 20,
        `held under its content: ${natural} -> ${held.frames[0].island.height}`
      );
      for (const [label, run] of [
        ['free', free],
        ['held', held],
      ]) {
        const [first] = run.frames;
        for (const [index, at] of run.frames.entries()) {
          const where = `${label}, frame ${index}`;
          assert.ok(at.overflow <= 0, `${where}: the island scrolls itself by ${at.overflow}px`);
          assert.ok(
            Math.abs(at.island.width - first.island.width) <= 0.5,
            `${where}: width ${first.island.width} -> ${at.island.width}`
          );
          assert.ok(
            Math.abs(at.island.height - first.island.height) <= 0.5,
            `${where}: height ${first.island.height} -> ${at.island.height}`
          );
          assert.ok(
            Math.abs(at.head - first.head) <= 0.5 && Math.abs(at.end - first.end) <= 0.5,
            `${where}: head or foot slid`
          );
        }
        assert.deepEqual(
          moved({ pill: Object.values(run.pill) }, { pill: Object.values(run.back) }),
          [],
          `${label}: the pill comes back where it was`
        );
      }
    });
  }
});
